//! Kitsune 编排会话登记表 (`~/.pi-kitsune/orchestrated-sessions.json`):
//! - 统一记录所有由 Kitsune 编排且落盘至外部 CLI 原生历史目录的会话（群聊成员、ACP/非临时桥接 Worker）；
//! - 供 `session_fs::list_projects_and_sessions` 过滤侧栏污染；
//! - 供 `lib.rs::start_session` 在 `take_conflicting_codex` 前拦截冲突打开，防误杀在途群聊成员。

use crate::backends::AgentKind;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestratedKind {
    BridgeWorker,
    RoomMember,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestratedRecord {
    pub session_id: String,
    pub agent_kind: AgentKind,
    #[serde(default)]
    pub remote_session_id: Option<String>,
    #[serde(default)]
    pub session_path: Option<String>,
    pub role: OrchestratedKind,
    pub owner_id: String,
    pub updated_at_ms: u64,
}

fn norm_path(p: &str) -> String {
    let stripped = p.trim().strip_prefix(r"\\?\").unwrap_or(p.trim());
    stripped
        .trim_end_matches(['\\', '/'])
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn default_registry_path() -> Option<PathBuf> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    Some(
        PathBuf::from(home)
            .join(".pi-kitsune")
            .join("orchestrated-sessions.json"),
    )
}

pub fn load_records_from_path(path: &Path) -> Vec<OrchestratedRecord> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<OrchestratedRecord>>(&text).unwrap_or_default()
}

pub fn save_records_to_path(path: &Path, records: &[OrchestratedRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建登记表目录失败: {e}"))?;
    }
    let text =
        serde_json::to_string_pretty(records).map_err(|e| format!("序列化登记表失败: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写入登记表临时文件失败: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换登记表文件失败: {e}")
    })
}

pub struct OrchestratedRegistry {
    path: Option<PathBuf>,
    records: RwLock<Vec<OrchestratedRecord>>,
}

impl OrchestratedRegistry {
    pub fn load_default() -> Self {
        let path = default_registry_path();
        let records = path
            .as_deref()
            .map(load_records_from_path)
            .unwrap_or_default();
        Self {
            path,
            records: RwLock::new(records),
        }
    }

    #[cfg(test)]
    pub fn with_path(path: PathBuf) -> Self {
        let records = load_records_from_path(&path);
        Self {
            path: Some(path),
            records: RwLock::new(records),
        }
    }

    /// 登记或更新一条编排会话映射（按 `session_id` 去重更新并原子落盘）。
    pub fn register(
        &self,
        session_id: String,
        agent_kind: AgentKind,
        remote_session_id: Option<String>,
        session_path: Option<String>,
        role: OrchestratedKind,
        owner_id: String,
    ) {
        let rec = OrchestratedRecord {
            session_id: session_id.clone(),
            agent_kind,
            remote_session_id: remote_session_id
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            session_path: session_path
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            role,
            owner_id,
            updated_at_ms: now_ms(),
        };
        let snapshot = {
            let Ok(mut guard) = self.records.write() else {
                return;
            };
            if let Some(existing) = guard.iter_mut().find(|r| r.session_id == session_id) {
                if rec.remote_session_id.is_some() {
                    existing.remote_session_id = rec.remote_session_id;
                }
                if rec.session_path.is_some() {
                    existing.session_path = rec.session_path;
                }
                existing.updated_at_ms = rec.updated_at_ms;
            } else {
                guard.push(rec);
            }
            // 控制登记表体量（保留最近 2000 条）
            if guard.len() > 2000 {
                guard.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
                guard.truncate(2000);
            }
            guard.clone()
        };
        if let Some(ref p) = self.path {
            if let Err(e) = save_records_to_path(p, &snapshot) {
                eprintln!("[registry] 保存编排会话登记表失败: {e}");
            }
        }
    }

    /// 判定外部 CLI 原生历史条目是否属于 Kitsune 编排会话（用于侧栏过滤）。
    pub fn matches_native_session(
        &self,
        agent_kind: AgentKind,
        remote_id: Option<&str>,
        session_path: Option<&str>,
    ) -> Option<OrchestratedRecord> {
        let needle_id = remote_id.map(str::trim).filter(|s| !s.is_empty());
        let needle_path = session_path
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(norm_path);

        let guard = self.records.read().ok()?;
        guard
            .iter()
            .find(|r| {
                if r.agent_kind != agent_kind {
                    return false;
                }
                let id_hit = match (needle_id, r.remote_session_id.as_deref()) {
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => false,
                };
                let path_hit = match (needle_path.as_deref(), r.session_path.as_deref()) {
                    (Some(a), Some(b)) => a == norm_path(b),
                    _ => false,
                };
                id_hit || path_hit
            })
            .cloned()
    }
}

static GLOBAL_REGISTRY: OnceLock<OrchestratedRegistry> = OnceLock::new();

pub fn global_registry() -> &'static OrchestratedRegistry {
    GLOBAL_REGISTRY.get_or_init(OrchestratedRegistry::load_default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_persists_and_matches_case_insensitive_paths_and_ids() {
        let tmp = std::env::temp_dir().join(format!(
            "kitsune-registry-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);

        let reg = OrchestratedRegistry::with_path(tmp.clone());
        reg.register(
            "room_m_1".into(),
            AgentKind::Codex,
            Some("01a20b8e-bd7e-7da0-99ef-4f8df96339ff".into()),
            Some(r"C:\Users\Demo\.codex\sessions\rollout-1.jsonl".into()),
            OrchestratedKind::RoomMember,
            "room_1".into(),
        );

        // 重新从磁盘加载验证原子持久化
        let reg2 = OrchestratedRegistry::with_path(tmp.clone());
        let hit_id = reg2.matches_native_session(
            AgentKind::Codex,
            Some("01A20B8E-BD7E-7DA0-99EF-4F8DF96339FF"),
            None,
        );
        assert_eq!(hit_id.as_ref().map(|r| r.owner_id.as_str()), Some("room_1"));

        let hit_path = reg2.matches_native_session(
            AgentKind::Codex,
            None,
            Some("c:/users/demo/.codex/sessions/rollout-1.jsonl"),
        );
        assert!(hit_path.is_some());

        // 不同 AgentKind 不误匹配
        assert!(reg2
            .matches_native_session(
                AgentKind::Claude,
                Some("01a20b8e-bd7e-7da0-99ef-4f8df96339ff"),
                None,
            )
            .is_none());

        let _ = std::fs::remove_file(&tmp);
    }
}
