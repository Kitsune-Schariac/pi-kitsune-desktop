//! 群聊房间独立持久化 (`~/.pi-kitsune/rooms/<room-id>/{meta.json, transcript.jsonl}`):
//! - 每房间独立异步写锁保证单写者追加 `transcript.jsonl` 与全局单调自增 `seq`；
//! - `derive_member_cursors` 纯函数从 `MemberDelivery` 推导各成员游标，彻底杜绝并发回复漏消息与崩溃漂移；
//! - 损坏行静默跳过，符合 `database-guidelines.md`。

use crate::rooms::types::{RoomMemberBadge, RoomMeta, RoomSummary, TranscriptRecord};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::Mutex as AsyncMutex;

fn kitsune_rooms_root() -> Result<PathBuf, String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_err(|_| "无法定位用户主目录".to_string())?;
    Ok(PathBuf::from(home).join(".pi-kitsune").join("rooms"))
}

fn sanitize_room_id(id: &str) -> Result<String, String> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err("非法 roomId".into());
    }
    Ok(trimmed.to_string())
}

pub fn room_dir(room_id: &str) -> Result<PathBuf, String> {
    let safe = sanitize_room_id(room_id)?;
    Ok(kitsune_rooms_root()?.join(safe))
}

fn room_write_lock(room_id: &str) -> Arc<AsyncMutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(room_id.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
    )
}

pub fn save_room_meta_in(dir: &Path, meta: &RoomMeta) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建群聊目录失败: {e}"))?;
    let path = dir.join("meta.json");
    let tmp = dir.join("meta.json.tmp");
    let text = serde_json::to_string_pretty(meta).map_err(|e| format!("序列化房间配置失败: {e}"))?;
    fs::write(&tmp, text).map_err(|e| format!("写入房间临时配置失败: {e}"))?;
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
    fs::rename(&tmp, &path).map_err(|e| format!("替换房间配置文件失败: {e}"))?;
    Ok(())
}

pub fn load_room_meta_in(dir: &Path) -> Result<RoomMeta, String> {
    let path = dir.join("meta.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("读取群聊配置失败: {e}"))?;
    let mut meta: RoomMeta =
        serde_json::from_str(&text).map_err(|e| format!("解析群聊配置失败: {e}"))?;
    meta.routing = meta.routing.normalize();
    Ok(meta)
}

pub fn read_transcript_in(dir: &Path) -> Vec<TranscriptRecord> {
    let path = dir.join("transcript.jsonl");
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(rec) = serde_json::from_str::<TranscriptRecord>(trimmed) {
            out.push(rec);
        }
    }
    out.sort_by_key(TranscriptRecord::seq);
    out
}

/// 纯函数：由 `transcript.jsonl` 中的 `MemberDelivery` 权威推导每个成员的 `last_seen_seq`。
/// 绝不使用 `AgentMessage.seq` 推进游标，确保并发回复下不漏读兄弟成员的回复。
pub fn derive_member_cursors(records: &[TranscriptRecord]) -> HashMap<String, u64> {
    let mut cursors: HashMap<String, u64> = HashMap::new();
    for r in records {
        if let TranscriptRecord::MemberDelivery {
            member_id,
            up_to_seq,
            ..
        } = r
        {
            let entry = cursors.entry(member_id.clone()).or_insert(0);
            if *up_to_seq > *entry {
                *entry = *up_to_seq;
            }
        }
    }
    cursors
}

/// 单写者追加记录到 `transcript.jsonl` 并分配严格单调自增 `seq`。
pub fn append_records_in(dir: &Path, mut batch: Vec<TranscriptRecord>) -> Result<Vec<TranscriptRecord>, String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建群聊目录失败: {e}"))?;
    let existing = read_transcript_in(dir);
    let mut next_seq = existing.last().map(TranscriptRecord::seq).unwrap_or(0);

    let path = dir.join("transcript.jsonl");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| format!("打开群聊转录日志失败: {e}"))?;

    for rec in &mut batch {
        next_seq += 1;
        rec.set_seq(next_seq);
        let line = serde_json::to_string(rec).map_err(|e| format!("序列化转录记录失败: {e}"))?;
        writeln!(file, "{line}").map_err(|e| format!("追加转录记录失败: {e}"))?;
    }
    file.flush().map_err(|e| format!("刷盘转录日志失败: {e}"))?;
    Ok(batch)
}

pub async fn append_records_locked(
    room_id: &str,
    batch: Vec<TranscriptRecord>,
    touch_ts: Option<u64>,
) -> Result<Vec<TranscriptRecord>, String> {
    let lock = room_write_lock(room_id);
    let _g = lock.lock().await;
    let dir = room_dir(room_id)?;
    let written = append_records_in(&dir, batch)?;
    if let Some(ts) = touch_ts {
        if let Ok(mut meta) = load_room_meta_in(&dir) {
            meta.updated_at = ts;
            let _ = save_room_meta_in(&dir, &meta);
        }
    }
    Ok(written)
}

pub async fn save_room_meta_locked(meta: &RoomMeta) -> Result<(), String> {
    let lock = room_write_lock(&meta.room_id);
    let _g = lock.lock().await;
    let dir = room_dir(&meta.room_id)?;
    save_room_meta_in(&dir, meta)
}

pub fn load_room_meta(room_id: &str) -> Result<RoomMeta, String> {
    let dir = room_dir(room_id)?;
    load_room_meta_in(&dir)
}

pub fn read_transcript(room_id: &str) -> Result<Vec<TranscriptRecord>, String> {
    let dir = room_dir(room_id)?;
    Ok(read_transcript_in(&dir))
}

pub async fn delete_room_dir(room_id: &str) -> Result<(), String> {
    let lock = room_write_lock(room_id);
    let _g = lock.lock().await;
    let dir = room_dir(room_id)?;
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("删除群聊目录失败: {e}"))?;
    }
    Ok(())
}

pub fn list_all_rooms() -> Result<Vec<RoomSummary>, String> {
    let root = kitsune_rooms_root()?;
    if !root.exists() {
        return Ok(Vec::new());
    }
    let Ok(rd) = fs::read_dir(&root) else {
        return Ok(Vec::new());
    };
    let mut rooms = Vec::new();
    for entry in rd.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(meta) = load_room_meta_in(&dir) else {
            continue;
        };
        let records = read_transcript_in(&dir);
        let last_preview = records
            .iter()
            .rev()
            .find_map(|r| match r {
                TranscriptRecord::UserMessage { text, .. } => {
                    Some(text.lines().next().unwrap_or("").trim().chars().take(60).collect::<String>())
                }
                TranscriptRecord::AgentMessage { alias, text, .. } if !text.trim().is_empty() => {
                    let first: String = text.lines().next().unwrap_or("").trim().chars().take(50).collect();
                    Some(format!("{alias}: {first}"))
                }
                _ => None,
            })
            .unwrap_or_default();
        rooms.push(RoomSummary {
            room_id: meta.room_id,
            title: meta.title,
            cwd: meta.cwd,
            updated_at: meta.updated_at,
            members: meta
                .members
                .into_iter()
                .map(|m| RoomMemberBadge {
                    member_id: m.member_id,
                    agent_kind: m.agent_kind,
                    alias: m.alias,
                    muted: m.muted,
                })
                .collect(),
            last_preview,
        });
    }
    rooms.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(rooms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::AgentKind;
    use crate::rooms::types::{RoomMember, RoomRoutingConfig};

    #[test]
    fn concurrent_member_delivery_derives_cursors_without_losing_sibling_replies() {
        let dir = std::env::temp_dir().join(format!("kitsune-room-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let meta = RoomMeta {
            version: 1,
            room_id: "r1".into(),
            title: "评审群".into(),
            cwd: ".".into(),
            created_at: 100,
            updated_at: 100,
            routing: RoomRoutingConfig::default(),
            members: vec![
                RoomMember {
                    member_id: "m_a".into(),
                    agent_kind: AgentKind::Claude,
                    alias: "Claude".into(),
                    provider: None,
                    model: None,
                    thinking_level: None,
                    permission_mode: None,
                    persona: String::new(),
                    muted: false,
                    native_session_path: None,
                    native_remote_session_id: None,
                    worker_session_id: "room_r1_m_a".into(),
                },
                RoomMember {
                    member_id: "m_b".into(),
                    agent_kind: AgentKind::Codex,
                    alias: "Codex".into(),
                    provider: None,
                    model: None,
                    thinking_level: None,
                    permission_mode: None,
                    persona: String::new(),
                    muted: false,
                    native_session_path: None,
                    native_remote_session_id: None,
                    worker_session_id: "room_r1_m_b".into(),
                },
            ],
        };
        save_room_meta_in(&dir, &meta).unwrap();

        // seq=1 用户提问 @all
        let r1 = append_records_in(
            &dir,
            vec![TranscriptRecord::UserMessage {
                seq: 0,
                ts: 1,
                text: "请并行评审".into(),
                mentions: vec!["all".into()],
            }],
        )
        .unwrap();
        assert_eq!(r1[0].seq(), 1);

        // 并行回复：B 先落盘 (delivery up_to_seq=1, reply seq=3), A 后落盘 (delivery up_to_seq=1, reply seq=5)
        let b_written = append_records_in(
            &dir,
            vec![
                TranscriptRecord::MemberDelivery {
                    seq: 0,
                    ts: 2,
                    member_id: "m_b".into(),
                    up_to_seq: 1,
                    trigger_seq: 1,
                },
                TranscriptRecord::AgentMessage {
                    seq: 0,
                    ts: 2,
                    member_id: "m_b".into(),
                    alias: "Codex".into(),
                    agent_kind: AgentKind::Codex,
                    worker_session_id: "room_r1_m_b".into(),
                    reply_to_seq: 1,
                    hop: 0,
                    read_only: true,
                    text: "B 的审查意见".into(),
                    tool_summary: Vec::new(),
                    usage: None,
                    duration_ms: 100,
                    status: "ok".into(),
                    error: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(b_written[0].seq(), 2);
        assert_eq!(b_written[1].seq(), 3);

        let a_written = append_records_in(
            &dir,
            vec![
                TranscriptRecord::MemberDelivery {
                    seq: 0,
                    ts: 3,
                    member_id: "m_a".into(),
                    up_to_seq: 1,
                    trigger_seq: 1,
                },
                TranscriptRecord::AgentMessage {
                    seq: 0,
                    ts: 3,
                    member_id: "m_a".into(),
                    alias: "Claude".into(),
                    agent_kind: AgentKind::Claude,
                    worker_session_id: "room_r1_m_a".into(),
                    reply_to_seq: 1,
                    hop: 0,
                    read_only: true,
                    text: "A 的审查意见".into(),
                    tool_summary: Vec::new(),
                    usage: None,
                    duration_ms: 120,
                    status: "ok".into(),
                    error: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(a_written[1].seq(), 5);

        // 模拟一条坏行（断电残行），确保读取安全跳过
        let mut f = OpenOptions::new()
            .append(true)
            .open(dir.join("transcript.jsonl"))
            .unwrap();
        writeln!(f, "{{corrupted json").unwrap();

        let all = read_transcript_in(&dir);
        assert_eq!(all.len(), 5);
        let cursors = derive_member_cursors(&all);
        // 关键断言：A 和 B 的游标都停在 trigger_seq=1，而非各自的 reply_seq (5 / 3)！
        assert_eq!(cursors.get("m_a").copied(), Some(1));
        assert_eq!(cursors.get("m_b").copied(), Some(1));

        let _ = fs::remove_dir_all(&dir);
    }
}
