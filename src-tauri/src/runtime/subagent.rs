//! 异步子代理线程状态机 (`SubagentManager`) 与磁盘持久化：
//! - 原子持久化至 `~/.pi-kitsune/subagents/<owner>/<subagent-id>/{meta.json,events.jsonl,output.md}`；
//! - 应用重启或切换重开时自动加载历史记录，将遗留的 `Running`/`WaitingApproval` 幽灵态安全标为 `Interrupted`；
//! - `spawn_subagent` 校验护栏与写租约后毫秒级返回 `subagentId`，实际执行走异步后台轮次；
//! - 支持多轮续聊 (`send_message`)、人工直连纠偏 (`send_user_message`)、分页检查超长 `output.md` 与停止清理。

use crate::backends::{AccessMode, AgentKind, MessageUsage};
use crate::bridge::config::{agent_kind_key, load_bridge_config};
use crate::bridge::history::{save_bridge_history_record, BridgeHistoryRecord};
use crate::runtime::invoker::{invoke_agent, InvokeOutput, InvokeRequest, ToolCountSummary};
use crate::runtime::pool::{generate_instance_token, RuntimePool};
use crate::runtime::wakeup::{global_wakeup_coordinator, ParentInboxEntry};
use crate::runtime::worktree::{
    cleanup_subagent_worktree, inspect_worktree_diff as inspect_wt_diff, merge_subagent_worktree,
    prepare_subagent_worktree, WorktreeCleanupResult, WorktreeDiffReport,
};
use crate::runtime::write_lease::{global_write_leases, LeaseHolder, WriteLeaseGuard};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const META_PREVIEW_CHARS: usize = 4000;

pub(crate) fn default_subagents_root() -> Option<PathBuf> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    Some(PathBuf::from(home).join(".pi-kitsune").join("subagents"))
}

pub(crate) fn sanitize_segment(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if s.is_empty() {
        "unknown".into()
    } else {
        s
    }
}

pub(crate) fn write_atomic_file(target: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建持久化目录失败: {e}"))?;
    }
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = target.with_file_name(format!("{file_name}.tmp"));
    fs::write(&tmp, bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;
    if target.exists() {
        let _ = fs::remove_file(target);
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换持久化文件失败: {e}")
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentMode {
    ReadOnly,
    Worktree,
    SharedWrite,
}

impl SubagentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Worktree => "worktree",
            Self::SharedWrite => "shared_write",
        }
    }

    pub fn to_access_mode(self) -> AccessMode {
        match self {
            Self::ReadOnly => AccessMode::ReadOnly,
            Self::Worktree | Self::SharedWrite => AccessMode::ReadWrite,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    Running,
    Idle,
    WaitingApproval,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl SubagentStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::WaitingApproval)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Idle => "idle",
            Self::WaitingApproval => "waiting_approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRecord {
    pub subagent_id: String,
    pub owner_session_id: String,
    pub caller_kind: AgentKind,
    pub target: AgentKind,
    #[serde(default)]
    pub role: Option<String>,
    pub mode: SubagentMode,
    pub status: SubagentStatus,
    pub cwd: String,
    #[serde(default)]
    pub worker_session_id: Option<String>,
    #[serde(default)]
    pub remote_session_id: Option<String>,
    #[serde(default)]
    pub native_session_path: Option<String>,
    #[serde(default)]
    pub repo_root: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree_path: Option<String>,
    #[serde(default)]
    pub worktree_merged: bool,
    #[serde(default)]
    pub worktree_cleaned: bool,
    #[serde(default)]
    pub output_path: Option<String>,
    #[serde(default)]
    pub latest_output: String,
    #[serde(default)]
    pub recent_tools: Vec<ToolCountSummary>,
    #[serde(default)]
    pub total_usage: Option<MessageUsage>,
    #[serde(default)]
    pub last_duration_ms: Option<u64>,
    #[serde(default = "default_turn_one")]
    pub turn_count: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub pending_approval: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
}

fn default_turn_one() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEventItem {
    pub ts: u64,
    pub event_type: String,
    pub status: SubagentStatus,
    pub turn_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SpawnSubagentParams {
    pub owner_session_id: String,
    pub caller_kind: AgentKind,
    pub target_kind: AgentKind,
    pub cwd: String,
    pub prompt: String,
    pub mode: SubagentMode,
    pub role: Option<String>,
    pub depth: u8,
    pub session_chain: Vec<String>,
    pub tool_call_id: Option<String>,
    pub inactivity_timeout_sec: u64,
    pub model: Option<String>,
    pub claude_max_budget_usd: Option<f64>,
}

struct SubagentEntry {
    record: SubagentRecord,
    active_cancel: Option<CancellationToken>,
    active_turn_id: u64,
    superseded_turns: HashSet<u64>,
    in_flight_done: Option<Arc<Notify>>,
}

pub struct SubagentManager {
    entries: Mutex<HashMap<String, SubagentEntry>>,
    storage_root: Option<PathBuf>,
    loaded_owners: Mutex<HashSet<String>>,
    loaded_all: Mutex<bool>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn merge_usage(acc: &mut Option<MessageUsage>, next: MessageUsage) {
    match acc {
        None => *acc = Some(next),
        Some(prev) => {
            prev.input += next.input;
            prev.output += next.output;
            prev.cache_read += next.cache_read;
            prev.cache_write += next.cache_write;
            prev.cost = match (prev.cost, next.cost) {
                (Some(a), Some(b)) => Some(a + b),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            };
        }
    }
}

fn emit_subagent_event(app: &AppHandle, event_kind: &str, record: &SubagentRecord) {
    let _ = app.emit(
        "subagent_event",
        json!({
            "type": event_kind,
            "subagent": record,
        }),
    );
}

fn emit_bridge_failure(
    app: &AppHandle,
    call_id: &str,
    owner_session_id: &str,
    target_kind: AgentKind,
    duration_ms: u64,
    error: &str,
) {
    let _ = app.emit(
        "bridge_event",
        json!({
            "type": "call_finished",
            "callId": call_id,
            "kind": "bridge",
            "ownerSessionId": owner_session_id,
            "workerSessionId": "",
            "targetKind": target_kind,
            "status": "error",
            "reply": "",
            "truncated": false,
            "toolSummary": [],
            "usage": null,
            "durationMs": duration_ms,
            "error": error,
        }),
    );
}

impl SubagentManager {
    pub fn new() -> Self {
        Self::with_storage_root(default_subagents_root())
    }

    pub fn with_storage_root(storage_root: Option<PathBuf>) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            storage_root,
            loaded_owners: Mutex::new(HashSet::new()),
            loaded_all: Mutex::new(false),
        }
    }

    fn subagent_dir(&self, owner_session_id: &str, subagent_id: &str) -> Option<PathBuf> {
        self.storage_root.as_ref().map(|root| {
            root.join(sanitize_segment(owner_session_id))
                .join(sanitize_segment(subagent_id))
        })
    }

    fn meta_file_path(&self, owner_session_id: &str, subagent_id: &str) -> Option<PathBuf> {
        self.subagent_dir(owner_session_id, subagent_id)
            .map(|d| d.join("meta.json"))
    }

    fn output_file_path(&self, owner_session_id: &str, subagent_id: &str) -> Option<PathBuf> {
        self.subagent_dir(owner_session_id, subagent_id)
            .map(|d| d.join("output.md"))
    }

    fn events_file_path(&self, owner_session_id: &str, subagent_id: &str) -> Option<PathBuf> {
        self.subagent_dir(owner_session_id, subagent_id)
            .map(|d| d.join("events.jsonl"))
    }

    fn persist_meta(&self, record: &SubagentRecord) {
        let Some(meta_path) = self.meta_file_path(&record.owner_session_id, &record.subagent_id)
        else {
            return;
        };
        let mut slim = record.clone();
        if slim.latest_output.chars().count() > META_PREVIEW_CHARS {
            slim.latest_output = slim.latest_output.chars().take(META_PREVIEW_CHARS).collect();
        }
        if let Ok(json) = serde_json::to_string_pretty(&slim) {
            if let Err(e) = write_atomic_file(&meta_path, json.as_bytes()) {
                eprintln!("[subagent] 写入 meta.json 失败: {e}");
            }
        }
    }

    fn persist_output(&self, owner_session_id: &str, subagent_id: &str, text: &str) -> Option<String> {
        let out_path = self.output_file_path(owner_session_id, subagent_id)?;
        if let Err(e) = write_atomic_file(&out_path, text.as_bytes()) {
            eprintln!("[subagent] 写入 output.md 失败: {e}");
            return None;
        }
        Some(out_path.to_string_lossy().replace('\\', "/"))
    }

    fn append_event(
        &self,
        owner_session_id: &str,
        subagent_id: &str,
        event_type: &str,
        status: SubagentStatus,
        turn_count: u32,
        message: Option<String>,
        error: Option<String>,
    ) {
        let Some(events_path) = self.events_file_path(owner_session_id, subagent_id) else {
            return;
        };
        if let Some(parent) = events_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let item = SubagentEventItem {
            ts: now_ms(),
            event_type: event_type.to_string(),
            status,
            turn_count,
            message,
            error,
        };
        let Ok(line) = serde_json::to_string(&item) else {
            return;
        };
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&events_path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    fn load_owner_dir(&self, owner_dir: &Path) {
        let Ok(rd) = fs::read_dir(owner_dir) else {
            return;
        };
        for entry in rd.flatten() {
            let sub_dir = entry.path();
            if !sub_dir.is_dir() {
                continue;
            }
            let meta_path = sub_dir.join("meta.json");
            if !meta_path.is_file() {
                continue;
            }
            let Ok(text) = fs::read_to_string(&meta_path) else {
                continue;
            };
            let Ok(mut rec) = serde_json::from_str::<SubagentRecord>(&text) else {
                continue;
            };

            let out_path = sub_dir.join("output.md");
            if out_path.is_file() {
                rec.output_path = Some(out_path.to_string_lossy().replace('\\', "/"));
                if let Ok(full_md) = fs::read_to_string(&out_path) {
                    rec.latest_output = full_md;
                }
            }

            let mut was_ghost = false;
            {
                let Ok(mut g) = self.entries.lock() else {
                    continue;
                };
                if g.contains_key(&rec.subagent_id) {
                    continue;
                }
                // 防幽灵状态：磁盘遗留的 Running / WaitingApproval 进程在重启后已不存在，自动修正为 Interrupted
                if rec.status.is_active() {
                    rec.status = SubagentStatus::Interrupted;
                    rec.pending_approval = false;
                    rec.last_error = Some("应用重启或后台进程已中断，可发送消息继续执行".into());
                    rec.updated_at_ms = now_ms();
                    was_ghost = true;
                }
                g.insert(
                    rec.subagent_id.clone(),
                    SubagentEntry {
                        record: rec.clone(),
                        active_cancel: None,
                        active_turn_id: rec.turn_count as u64,
                        superseded_turns: HashSet::new(),
                        in_flight_done: None,
                    },
                );
            }
            if was_ghost {
                self.persist_meta(&rec);
                self.append_event(
                    &rec.owner_session_id,
                    &rec.subagent_id,
                    "interrupted",
                    rec.status,
                    rec.turn_count,
                    Some("重启恢复检测为已中断".into()),
                    rec.last_error.clone(),
                );
            }
        }
    }

    pub fn ensure_owner_loaded(&self, owner_session_id: &str) {
        let Some(ref root) = self.storage_root else {
            return;
        };
        {
            let Ok(mut loaded) = self.loaded_owners.lock() else {
                return;
            };
            if loaded.contains(owner_session_id) {
                return;
            }
            loaded.insert(owner_session_id.to_string());
        }
        let owner_dir = root.join(sanitize_segment(owner_session_id));
        if owner_dir.is_dir() {
            self.load_owner_dir(&owner_dir);
        }
    }

    pub fn ensure_all_loaded(&self) {
        let Some(ref root) = self.storage_root else {
            return;
        };
        {
            let Ok(mut done) = self.loaded_all.lock() else {
                return;
            };
            if *done {
                return;
            }
            *done = true;
        }
        let Ok(rd) = fs::read_dir(root) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                self.load_owner_dir(&p);
            }
        }
    }

    pub fn count_active_for_owner(&self, owner_session_id: &str) -> usize {
        self.ensure_owner_loaded(owner_session_id);
        let Ok(g) = self.entries.lock() else {
            return 0;
        };
        g.values()
            .filter(|e| e.record.owner_session_id == owner_session_id && e.record.status.is_active())
            .count()
    }

    pub fn list_for_owner(&self, owner_session_id: &str) -> Vec<SubagentRecord> {
        self.ensure_owner_loaded(owner_session_id);
        let Ok(g) = self.entries.lock() else {
            return Vec::new();
        };
        let mut out: Vec<SubagentRecord> = g
            .values()
            .filter(|e| e.record.owner_session_id == owner_session_id)
            .map(|e| e.record.clone())
            .collect();
        out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        out
    }

    pub fn list_all(&self) -> Vec<SubagentRecord> {
        self.ensure_all_loaded();
        let Ok(g) = self.entries.lock() else {
            return Vec::new();
        };
        let mut out: Vec<SubagentRecord> = g.values().map(|e| e.record.clone()).collect();
        out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms));
        out
    }

    /// 异步创建一个后台子代理并立即返回句柄（不阻塞等待推理完成）。
    pub fn spawn_subagent(
        self: &'static Arc<Self>,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        params: SpawnSubagentParams,
    ) -> Result<Value, (u16, String)> {
        let ts = now_ms();
        let subagent_id = format!("sa_{}_{}", ts, &generate_instance_token()[..6]);
        let call_id = format!("bc_{}_{}", ts, &generate_instance_token()[..8]);

        let worktree_handle = if params.mode == SubagentMode::Worktree {
            match prepare_subagent_worktree(&params.cwd, &subagent_id) {
                Ok(h) => Some(h),
                Err(e) => return Err((400, e)),
            }
        } else {
            None
        };

        let effective_cwd = worktree_handle
            .as_ref()
            .map(|h| h.worktree_path.clone())
            .unwrap_or_else(|| params.cwd.clone());

        let lease_guard = if params.mode != SubagentMode::ReadOnly {
            let holder = LeaseHolder::BridgeExecute {
                owner_session_id: params.owner_session_id.clone(),
                call_id: call_id.clone(),
                target_session_id: subagent_id.clone(),
                label: format!(
                    "{} → {} ({})",
                    params.caller_kind.badge(),
                    params.target_kind.badge(),
                    subagent_id
                ),
            };
            let res = if params.mode == SubagentMode::Worktree {
                global_write_leases().try_acquire(&effective_cwd, holder)
            } else {
                global_write_leases().acquire_or_transfer_from_parent(
                    &effective_cwd,
                    &params.owner_session_id,
                    holder,
                )
            };
            match res {
                Ok(g) => Some(g),
                Err(e) => {
                    if let Some(ref wt) = worktree_handle {
                        let _ = cleanup_subagent_worktree(
                            &subagent_id,
                            &wt.repo_root,
                            &wt.worktree_path,
                            &wt.branch,
                            true,
                        );
                    }
                    return Err((409, e));
                }
            }
        } else {
            None
        };

        let cancel_token = CancellationToken::new();
        let done_notify = Arc::new(Notify::new());
        let turn_id = 1u64;
        let output_path = self
            .output_file_path(&params.owner_session_id, &subagent_id)
            .map(|p| p.to_string_lossy().replace('\\', "/"));

        let record = SubagentRecord {
            subagent_id: subagent_id.clone(),
            owner_session_id: params.owner_session_id.clone(),
            caller_kind: params.caller_kind,
            target: params.target_kind,
            role: params.role.clone(),
            mode: params.mode,
            status: SubagentStatus::Running,
            cwd: effective_cwd,
            worker_session_id: None,
            remote_session_id: None,
            native_session_path: None,
            repo_root: worktree_handle.as_ref().map(|h| h.repo_root.clone()),
            base_commit: worktree_handle.as_ref().map(|h| h.base_commit.clone()),
            branch: worktree_handle.as_ref().map(|h| h.branch.clone()),
            worktree_path: worktree_handle.as_ref().map(|h| h.worktree_path.clone()),
            worktree_merged: false,
            worktree_cleaned: false,
            output_path,
            latest_output: String::new(),
            recent_tools: Vec::new(),
            total_usage: None,
            last_duration_ms: None,
            turn_count: 1,
            last_error: None,
            pending_approval: false,
            created_at_ms: ts,
            updated_at_ms: ts,
        };

        {
            let mut g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            g.insert(
                subagent_id.clone(),
                SubagentEntry {
                    record: record.clone(),
                    active_cancel: Some(cancel_token.clone()),
                    active_turn_id: turn_id,
                    superseded_turns: HashSet::new(),
                    in_flight_done: Some(Arc::clone(&done_notify)),
                },
            );
        }

        self.persist_meta(&record);
        let prompt_preview: String = params.prompt.trim().chars().take(180).collect();
        self.append_event(
            &record.owner_session_id,
            &record.subagent_id,
            "created",
            record.status,
            record.turn_count,
            Some(prompt_preview),
            None,
        );
        emit_subagent_event(app, "created", &record);

        let app_c = app.clone();
        let pool_c = Arc::clone(pool);
        let sa_id_c = subagent_id.clone();
        let prompt_c = params.prompt.clone();
        let timeout_sec = params.inactivity_timeout_sec;
        let model = params.model.clone();
        let claude_budget = params.claude_max_budget_usd;
        let depth = params.depth;
        let chain = params.session_chain.clone();
        let tool_call_id = params.tool_call_id.clone();

        tokio::spawn(async move {
            self.run_background_turn(
                app_c,
                pool_c,
                sa_id_c,
                turn_id,
                call_id,
                prompt_c,
                depth,
                chain,
                tool_call_id,
                timeout_sec,
                model,
                claude_budget,
                cancel_token,
                done_notify,
                lease_guard,
            )
            .await;
        });

        Ok(json!({
            "subagentId": subagent_id,
            "target": agent_kind_key(params.target_kind),
            "role": params.role,
            "mode": params.mode.as_str(),
            "status": "running",
            "turnCount": 1,
            "branch": worktree_handle.as_ref().map(|h| h.branch.clone()),
            "worktreePath": worktree_handle.as_ref().map(|h| h.worktree_path.clone()),
            "setupCopied": worktree_handle.as_ref().map(|h| h.setup_copied.clone()).unwrap_or_default(),
            "notice": "Subagent started asynchronously in background. Do NOT poll kitsune_inspect_agent in a loop; end your turn or continue independent work, and Kitsune will wake you automatically when it finishes or needs attention.",
        }))
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        self: &'static Arc<Self>,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        owner_session_id: &str,
        subagent_id: &str,
        message: String,
        interrupt: bool,
        tool_call_id: Option<String>,
        inactivity_timeout_sec: Option<u64>,
    ) -> Result<Value, (u16, String)> {
        self.send_message_inner(
            app,
            pool,
            Some(owner_session_id),
            subagent_id,
            message,
            interrupt,
            false,
            tool_call_id,
            inactivity_timeout_sec,
        )
        .await
    }

    /// 供「代理」舰队面板直接向任意持久子代理发送人工直连纠偏消息。
    pub async fn send_user_message(
        self: &'static Arc<Self>,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        subagent_id: &str,
        message: String,
        interrupt: bool,
    ) -> Result<Value, String> {
        self.send_message_inner(
            app,
            pool,
            None,
            subagent_id,
            message,
            interrupt,
            true,
            None,
            None,
        )
        .await
        .map_err(|(_, e)| e)
    }

    #[allow(clippy::too_many_arguments)]
    async fn send_message_inner(
        self: &'static Arc<Self>,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        expected_owner: Option<&str>,
        subagent_id: &str,
        message: String,
        interrupt: bool,
        from_human: bool,
        tool_call_id: Option<String>,
        inactivity_timeout_sec: Option<u64>,
    ) -> Result<Value, (u16, String)> {
        self.ensure_all_loaded();

        enum Action {
            Steer {
                owner_session_id: String,
                worker_sid: String,
                turn_count: u32,
                target: AgentKind,
            },
            InterruptAndWait {
                cancel: CancellationToken,
                done: Option<Arc<Notify>>,
            },
            StartNextTurn,
        }

        let action = {
            let mut g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get_mut(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if let Some(owner) = expected_owner {
                if entry.record.owner_session_id != owner {
                    return Err((403, "无权操作其他会话派生的子代理".into()));
                }
            }
            if entry.record.mode == SubagentMode::Worktree && entry.record.worktree_cleaned {
                return Err((
                    409,
                    "该子代理的 Worktree 已被清理，无法继续在其隔离目录上执行。".into(),
                ));
            }
            if entry.record.status.is_active() {
                if interrupt {
                    let prev_turn = entry.active_turn_id;
                    entry.superseded_turns.insert(prev_turn);
                    let cancel = entry.active_cancel.clone().unwrap_or_default();
                    let done = entry.in_flight_done.clone();
                    Action::InterruptAndWait { cancel, done }
                } else if entry.record.status == SubagentStatus::Running
                    && entry.record.target.capabilities().steer
                {
                    if let Some(ref wsid) = entry.record.worker_session_id {
                        Action::Steer {
                            owner_session_id: entry.record.owner_session_id.clone(),
                            worker_sid: wsid.clone(),
                            turn_count: entry.record.turn_count,
                            target: entry.record.target,
                        }
                    } else {
                        return Err((
                            409,
                            "子代理正在初始化中，请稍后再试或传 interrupt: true 中断重发。".into(),
                        ));
                    }
                } else {
                    return Err((
                        409,
                        "目标子代理正在运行中，请等待其自动唤醒汇报后再续聊，或传 interrupt: true 中断当前轮并重发指令。".into(),
                    ));
                }
            } else {
                Action::StartNextTurn
            }
        };

        match action {
            Action::Steer {
                owner_session_id,
                worker_sid,
                turn_count,
                target,
            } => {
                let Some(slot) = pool.get_slot(&worker_sid) else {
                    return Err((409, "子代理槽位暂不可用，请稍后重试或传 interrupt: true".into()));
                };
                let preview: String = message.trim().chars().take(160).collect();
                let mut rt = slot.runtime.lock().await;
                rt.steer(message, None)
                    .await
                    .map_err(|e| (500, format!("向运行中子代理插话失败: {e}")))?;
                self.append_event(
                    &owner_session_id,
                    subagent_id,
                    if from_human { "human_steer" } else { "agent_steer" },
                    SubagentStatus::Running,
                    turn_count,
                    Some(preview),
                    None,
                );
                return Ok(json!({
                    "subagentId": subagent_id,
                    "target": agent_kind_key(target),
                    "status": "running",
                    "delivery": "steered",
                    "turnCount": turn_count,
                }));
            }
            Action::InterruptAndWait { cancel, done } => {
                cancel.cancel();
                if let Some(notify) = done {
                    let _ = tokio::time::timeout(Duration::from_secs(3), notify.notified()).await;
                }
            }
            Action::StartNextTurn => {}
        }

        let cfg = load_bridge_config();
        let ts = now_ms();
        let call_id = format!("bc_{}_{}", ts, &generate_instance_token()[..8]);

        let (owner_session_id, caller_kind, target_kind, mode, cwd, prev_output, prev_turn_count) = {
            let g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if entry.record.status.is_active() {
                return Err((409, "上一轮中断尚未归位，请稍后重试发送消息。".into()));
            }
            (
                entry.record.owner_session_id.clone(),
                entry.record.caller_kind,
                entry.record.target,
                entry.record.mode,
                entry.record.cwd.clone(),
                entry.record.latest_output.clone(),
                entry.record.turn_count,
            )
        };

        let lease_guard = if mode != SubagentMode::ReadOnly {
            let holder = LeaseHolder::BridgeExecute {
                owner_session_id: owner_session_id.clone(),
                call_id: call_id.clone(),
                target_session_id: subagent_id.to_string(),
                label: format!(
                    "{} → {} ({})",
                    caller_kind.badge(),
                    target_kind.badge(),
                    subagent_id
                ),
            };
            let res = if mode == SubagentMode::Worktree {
                global_write_leases().try_acquire(&cwd, holder)
            } else {
                global_write_leases().acquire_or_transfer_from_parent(
                    &cwd,
                    &owner_session_id,
                    holder,
                )
            };
            match res {
                Ok(g) => Some(g),
                Err(e) => return Err((409, e)),
            }
        } else {
            None
        };

        let cancel_token = CancellationToken::new();
        let done_notify = Arc::new(Notify::new());
        let (turn_id, next_turn_count, updated_record, has_live_slot) = {
            let mut g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get_mut(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            entry.record.status = SubagentStatus::Running;
            entry.record.turn_count = entry.record.turn_count.saturating_add(1);
            entry.record.last_error = None;
            entry.record.pending_approval = false;
            entry.record.updated_at_ms = ts;
            entry.active_turn_id = entry.active_turn_id.saturating_add(1);
            entry.active_cancel = Some(cancel_token.clone());
            entry.in_flight_done = Some(Arc::clone(&done_notify));
            let has_slot = entry
                .record
                .worker_session_id
                .as_deref()
                .and_then(|sid| pool.get_slot(sid))
                .is_some();
            (
                entry.active_turn_id,
                entry.record.turn_count,
                entry.record.clone(),
                has_slot,
            )
        };

        self.persist_meta(&updated_record);
        let msg_preview: String = message.trim().chars().take(180).collect();
        self.append_event(
            &owner_session_id,
            subagent_id,
            if from_human { "user_message" } else { "follow_up" },
            updated_record.status,
            updated_record.turn_count,
            Some(msg_preview),
            None,
        );
        emit_subagent_event(app, "updated", &updated_record);

        let disk_prev = if prev_output.trim().is_empty() {
            updated_record
                .output_path
                .as_deref()
                .and_then(|p| fs::read_to_string(p).ok())
                .unwrap_or_default()
        } else {
            prev_output
        };

        let effective_prompt = if !has_live_slot && !disk_prev.trim().is_empty() {
            let preview: String = disk_prev.trim().chars().take(2400).collect();
            format!(
                "[Kitsune Subagent Context Resume — 第 {prev_turn_count} 轮已完成，以下为上一轮输出摘要]\n{preview}\n\n[本轮最新指令]\n{message}"
            )
        } else {
            message
        };

        let partner_cfg = cfg.partner_for(target_kind);
        let timeout_sec = inactivity_timeout_sec
            .unwrap_or(cfg.default_inactivity_timeout_sec)
            .clamp(120, 3600);

        let app_c = app.clone();
        let pool_c = Arc::clone(pool);
        let sa_id_c = subagent_id.to_string();
        let owner_c = owner_session_id.clone();
        tokio::spawn(async move {
            self.run_background_turn(
                app_c,
                pool_c,
                sa_id_c,
                turn_id,
                call_id,
                effective_prompt,
                1,
                vec![owner_c],
                tool_call_id,
                timeout_sec,
                partner_cfg.default_model,
                Some(cfg.claude_worker_max_budget_usd),
                cancel_token,
                done_notify,
                lease_guard,
            )
            .await;
        });

        Ok(json!({
            "subagentId": subagent_id,
            "target": agent_kind_key(target_kind),
            "status": "running",
            "delivery": if interrupt { "interrupted_and_restarted" } else { "continued" },
            "turnCount": next_turn_count,
            "notice": "Follow-up message dispatched asynchronously. End your turn or continue independent work; Kitsune will wake you automatically when the subagent completes.",
        }))
    }

    fn read_full_output_for_record(&self, rec: &SubagentRecord) -> String {
        if let Some(ref p) = rec.output_path {
            if let Ok(text) = fs::read_to_string(p) {
                if !text.is_empty() || rec.latest_output.is_empty() {
                    return text;
                }
            }
        }
        rec.latest_output.clone()
    }

    /// 检查单个子代理状态并按行分页读取输出（优先从完整 `output.md` 分页，突破 16K 截断）。
    pub fn inspect_subagent(
        &self,
        owner_session_id: &str,
        subagent_id: &str,
        offset_lines: Option<usize>,
        tail_lines: Option<usize>,
    ) -> Result<Value, (u16, String)> {
        self.ensure_owner_loaded(owner_session_id);
        let rec = {
            let g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if entry.record.owner_session_id != owner_session_id {
                return Err((403, "无权查看其他会话派生的子代理".into()));
            }
            entry.record.clone()
        };

        let full_output = self.read_full_output_for_record(&rec);
        let window = tail_lines.unwrap_or(80).clamp(1, 400);
        let lines: Vec<&str> = if full_output.is_empty() {
            Vec::new()
        } else {
            full_output.lines().collect()
        };
        let total_lines = lines.len();
        let (start_line, end_line, slice_text) = if total_lines == 0 {
            (0usize, 0usize, String::new())
        } else if let Some(offset) = offset_lines {
            let start = offset.min(total_lines);
            let end = (start + window).min(total_lines);
            (start, end, lines[start..end].join("\n"))
        } else {
            let start = total_lines.saturating_sub(window);
            (start, total_lines, lines[start..total_lines].join("\n"))
        };

        Ok(json!({
            "subagentId": rec.subagent_id,
            "target": agent_kind_key(rec.target),
            "role": rec.role,
            "mode": rec.mode.as_str(),
            "status": rec.status.as_str(),
            "turnCount": rec.turn_count,
            "workerSessionId": rec.worker_session_id,
            "branch": rec.branch,
            "worktreePath": rec.worktree_path,
            "outputPath": rec.output_path,
            "pendingApproval": rec.pending_approval,
            "recentTools": rec.recent_tools,
            "usage": rec.total_usage,
            "lastDurationMs": rec.last_duration_ms,
            "totalLines": total_lines,
            "startLine": start_line,
            "endLine": end_line,
            "tailOutput": slice_text,
            "error": rec.last_error,
            "updatedAtMs": rec.updated_at_ms,
        }))
    }

    /// 供右侧「代理」舰队视图下钻读取持久化详情、事件尾流与完整产物。
    pub fn read_detail(&self, subagent_id: &str, tail_events: usize) -> Result<Value, String> {
        self.ensure_all_loaded();
        let rec = {
            let g = self
                .entries
                .lock()
                .map_err(|_| "子代理管理器锁异常".to_string())?;
            g.get(subagent_id)
                .map(|e| e.record.clone())
                .ok_or_else(|| format!("子代理 {subagent_id} 不存在"))?
        };
        let full_output = self.read_full_output_for_record(&rec);
        let events = self.read_events_tail(&rec.owner_session_id, &rec.subagent_id, tail_events);
        Ok(json!({
            "subagent": rec,
            "events": events,
            "fullOutput": full_output,
        }))
    }

    fn read_events_tail(
        &self,
        owner_session_id: &str,
        subagent_id: &str,
        limit: usize,
    ) -> Vec<SubagentEventItem> {
        let Some(path) = self.events_file_path(owner_session_id, subagent_id) else {
            return Vec::new();
        };
        let Ok(text) = fs::read_to_string(&path) else {
            return Vec::new();
        };
        let mut list: Vec<SubagentEventItem> = text
            .lines()
            .filter_map(|line| {
                let t = line.trim();
                if t.is_empty() {
                    None
                } else {
                    serde_json::from_str::<SubagentEventItem>(t).ok()
                }
            })
            .collect();
        if list.len() > limit {
            list = list.split_off(list.len() - limit);
        }
        list
    }

    /// 显式停止单个子代理并释放槽位资源（不向 `ParentInbox` 触发唤醒；可选清理 worktree）。
    pub async fn stop_subagent(
        &self,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        owner_session_id: &str,
        subagent_id: &str,
        cleanup_worktree: bool,
    ) -> Result<Value, (u16, String)> {
        self.stop_subagent_inner(app, pool, Some(owner_session_id), subagent_id, cleanup_worktree)
            .await
    }

    pub async fn stop_by_id(
        &self,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        subagent_id: &str,
    ) -> Result<Value, String> {
        self.stop_subagent_inner(app, pool, None, subagent_id, false)
            .await
            .map_err(|(_, e)| e)
    }

    async fn stop_subagent_inner(
        &self,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        expected_owner: Option<&str>,
        subagent_id: &str,
        cleanup_worktree: bool,
    ) -> Result<Value, (u16, String)> {
        self.ensure_all_loaded();
        let (cancel, done, worker_sid, mut updated_record) = {
            let mut g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get_mut(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if let Some(owner) = expected_owner {
                if entry.record.owner_session_id != owner {
                    return Err((403, "无权停止其他会话派生的子代理".into()));
                }
            }
            let turn = entry.active_turn_id;
            entry.superseded_turns.insert(turn);
            let cancel = entry.active_cancel.take();
            let done = entry.in_flight_done.clone();
            let worker_sid = entry.record.worker_session_id.take();
            if entry.record.status.is_active() {
                entry.record.status = SubagentStatus::Cancelled;
                entry.record.pending_approval = false;
                entry.record.last_error = Some("已由用户或主会话停止".into());
                entry.record.updated_at_ms = now_ms();
            }
            (cancel, done, worker_sid, entry.record.clone())
        };

        if let Some(tok) = cancel {
            tok.cancel();
        }
        if let Some(wsid) = worker_sid {
            if let Some(slot) = pool.remove_slot(&wsid) {
                let mut rt = slot.runtime.lock().await;
                let _ = rt.stop().await;
            }
        }
        if let Some(notify) = done {
            let _ = tokio::time::timeout(Duration::from_millis(1500), notify.notified()).await;
        }

        let mut worktree_cleanup_error: Option<String> = None;
        if cleanup_worktree
            && updated_record.mode == SubagentMode::Worktree
            && !updated_record.worktree_cleaned
        {
            if let (Some(repo_root), Some(wt_path), Some(branch)) = (
                updated_record.repo_root.as_deref(),
                updated_record.worktree_path.as_deref(),
                updated_record.branch.as_deref(),
            ) {
                match cleanup_subagent_worktree(subagent_id, repo_root, wt_path, branch, true) {
                    Ok(_) => {
                        let mut g = self
                            .entries
                            .lock()
                            .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
                        if let Some(entry) = g.get_mut(subagent_id) {
                            entry.record.worktree_cleaned = true;
                            entry.record.updated_at_ms = now_ms();
                            updated_record = entry.record.clone();
                        }
                    }
                    Err(e) => worktree_cleanup_error = Some(e),
                }
            }
        }

        self.persist_meta(&updated_record);
        self.append_event(
            &updated_record.owner_session_id,
            &updated_record.subagent_id,
            "stopped",
            updated_record.status,
            updated_record.turn_count,
            Some("已手动停止".into()),
            updated_record.last_error.clone(),
        );
        emit_subagent_event(app, "stopped", &updated_record);

        Ok(json!({
            "subagentId": subagent_id,
            "status": updated_record.status.as_str(),
            "stopped": true,
            "worktreeCleaned": updated_record.worktree_cleaned,
            "worktreeCleanupError": worktree_cleanup_error,
        }))
    }

    pub fn inspect_worktree_diff(
        &self,
        expected_owner: Option<&str>,
        subagent_id: &str,
    ) -> Result<WorktreeDiffReport, (u16, String)> {
        self.ensure_all_loaded();
        let rec = {
            let g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if let Some(owner) = expected_owner {
                if entry.record.owner_session_id != owner {
                    return Err((403, "无权查看其他会话子代理的 Worktree Diff".into()));
                }
            }
            entry.record.clone()
        };
        if rec.mode != SubagentMode::Worktree {
            return Err((400, "仅 mode='worktree' 子代理支持独立 Diff 审阅".into()));
        }
        let (Some(repo_root), Some(wt_path), Some(branch), Some(base_commit)) = (
            rec.repo_root.as_deref(),
            rec.worktree_path.as_deref(),
            rec.branch.as_deref(),
            rec.base_commit.as_deref(),
        ) else {
            return Err((400, "子代理缺少 Worktree 元信息，无法生成 Diff".into()));
        };
        inspect_wt_diff(
            &rec.subagent_id,
            repo_root,
            wt_path,
            branch,
            base_commit,
            rec.worktree_merged,
            rec.worktree_cleaned,
        )
        .map_err(|e| (500, e))
    }

    pub fn merge_worktree(
        &self,
        app: Option<&AppHandle>,
        expected_owner: Option<&str>,
        subagent_id: &str,
        commit_message: Option<&str>,
        cleanup_after_merge: bool,
    ) -> Result<Value, (u16, String)> {
        self.ensure_all_loaded();
        let rec = {
            let g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if let Some(owner) = expected_owner {
                if entry.record.owner_session_id != owner {
                    return Err((403, "无权合并其他会话子代理的 Worktree".into()));
                }
            }
            if entry.record.status.is_active() {
                return Err((
                    409,
                    "子代理仍在运行或等待审批中，请待本轮结束后再执行合并。".into(),
                ));
            }
            entry.record.clone()
        };
        if rec.mode != SubagentMode::Worktree {
            return Err((400, "仅 mode='worktree' 子代理支持合并分支".into()));
        }
        let (Some(repo_root), Some(wt_path), Some(branch)) = (
            rec.repo_root.as_deref(),
            rec.worktree_path.as_deref(),
            rec.branch.as_deref(),
        ) else {
            return Err((400, "子代理缺少 Worktree 分支元信息".into()));
        };
        if rec.worktree_cleaned && !rec.worktree_merged {
            return Err((409, "Worktree 分支已被清理，无法执行合并".into()));
        }

        let merge_res = merge_subagent_worktree(
            subagent_id,
            repo_root,
            wt_path,
            branch,
            commit_message,
        )
        .map_err(|e| (409, e))?;

        let mut cleaned_now = rec.worktree_cleaned;
        let mut cleanup_note: Option<String> = None;
        if !merge_res.conflicted {
            if cleanup_after_merge && !rec.worktree_cleaned {
                match cleanup_subagent_worktree(subagent_id, repo_root, wt_path, branch, false) {
                    Ok(_) => cleaned_now = true,
                    Err(e) => cleanup_note = Some(e),
                }
            }
            let updated_record = {
                let mut g = self
                    .entries
                    .lock()
                    .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
                let Some(entry) = g.get_mut(subagent_id) else {
                    return Err((404, format!("子代理 {subagent_id} 不存在")));
                };
                entry.record.worktree_merged = true;
                entry.record.worktree_cleaned = cleaned_now;
                entry.record.updated_at_ms = now_ms();
                entry.record.clone()
            };
            self.persist_meta(&updated_record);
            self.append_event(
                &updated_record.owner_session_id,
                &updated_record.subagent_id,
                "worktree_merged",
                updated_record.status,
                updated_record.turn_count,
                Some(merge_res.message.clone()),
                cleanup_note.clone(),
            );
            if let Some(a) = app {
                emit_subagent_event(a, "updated", &updated_record);
            }
        } else {
            self.append_event(
                &rec.owner_session_id,
                &rec.subagent_id,
                "worktree_merge_conflict",
                rec.status,
                rec.turn_count,
                Some(merge_res.message.clone()),
                None,
            );
        }

        let mut val = serde_json::to_value(&merge_res)
            .map_err(|e| (500, format!("序列化合并结果失败: {e}")))?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("worktreeCleaned".into(), Value::Bool(cleaned_now));
            if let Some(note) = cleanup_note {
                obj.insert("cleanupWarning".into(), Value::String(note));
            }
        }
        Ok(val)
    }

    pub fn cleanup_worktree(
        &self,
        app: Option<&AppHandle>,
        expected_owner: Option<&str>,
        subagent_id: &str,
        force: bool,
    ) -> Result<WorktreeCleanupResult, (u16, String)> {
        self.ensure_all_loaded();
        let rec = {
            let g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if let Some(owner) = expected_owner {
                if entry.record.owner_session_id != owner {
                    return Err((403, "无权清理其他会话子代理的 Worktree".into()));
                }
            }
            if entry.record.status.is_active() {
                return Err((
                    409,
                    "子代理仍在运行中，请先停止该子代理后再清理其 Worktree。".into(),
                ));
            }
            entry.record.clone()
        };
        if rec.mode != SubagentMode::Worktree {
            return Err((400, "仅 mode='worktree' 子代理支持清理 Worktree".into()));
        }
        let (Some(repo_root), Some(wt_path), Some(branch)) = (
            rec.repo_root.as_deref(),
            rec.worktree_path.as_deref(),
            rec.branch.as_deref(),
        ) else {
            return Err((400, "子代理缺少 Worktree 路径元信息".into()));
        };
        if rec.worktree_cleaned {
            return Ok(WorktreeCleanupResult {
                subagent_id: subagent_id.to_string(),
                branch: branch.to_string(),
                worktree_path: wt_path.to_string(),
                branch_deleted: true,
                removed: false,
                message: "Worktree 此前已清理".to_string(),
            });
        }

        let res = cleanup_subagent_worktree(subagent_id, repo_root, wt_path, branch, force)
            .map_err(|e| (409, e))?;

        let updated_record = {
            let mut g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get_mut(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            entry.record.worktree_cleaned = true;
            entry.record.updated_at_ms = now_ms();
            entry.record.clone()
        };
        self.persist_meta(&updated_record);
        self.append_event(
            &updated_record.owner_session_id,
            &updated_record.subagent_id,
            "worktree_cleaned",
            updated_record.status,
            updated_record.turn_count,
            Some(res.message.clone()),
            None,
        );
        if let Some(a) = app {
            emit_subagent_event(a, "updated", &updated_record);
        }
        Ok(res)
    }

    /// 停止指定父会话拥有的全部子代理（供 UI「全部停止」及 `stop_session` 调用）。
    pub async fn stop_all_for_owner(
        &self,
        app: Option<&AppHandle>,
        pool: &Arc<RuntimePool>,
        owner_session_id: &str,
    ) -> u32 {
        self.ensure_owner_loaded(owner_session_id);
        let targets: Vec<(Option<CancellationToken>, Option<String>, SubagentRecord)> = {
            let Ok(mut g) = self.entries.lock() else {
                return 0;
            };
            let now = now_ms();
            let mut out = Vec::new();
            for entry in g.values_mut() {
                if entry.record.owner_session_id != owner_session_id {
                    continue;
                }
                let turn = entry.active_turn_id;
                entry.superseded_turns.insert(turn);
                let cancel = entry.active_cancel.take();
                let worker_sid = entry.record.worker_session_id.take();
                let was_active = entry.record.status.is_active();
                if was_active {
                    entry.record.status = SubagentStatus::Cancelled;
                    entry.record.pending_approval = false;
                    entry.record.last_error = Some("已全部停止子代理".into());
                    entry.record.updated_at_ms = now;
                }
                if was_active || cancel.is_some() || worker_sid.is_some() {
                    out.push((cancel, worker_sid, entry.record.clone()));
                }
            }
            out
        };

        let mut stopped_count = 0u32;
        for (cancel, worker_sid, rec) in targets {
            stopped_count += 1;
            if let Some(tok) = cancel {
                tok.cancel();
            }
            if let Some(wsid) = worker_sid {
                if let Some(slot) = pool.remove_slot(&wsid) {
                    let mut rt = slot.runtime.lock().await;
                    let _ = rt.stop().await;
                }
            }
            self.persist_meta(&rec);
            self.append_event(
                &rec.owner_session_id,
                &rec.subagent_id,
                "stopped",
                rec.status,
                rec.turn_count,
                Some("全部停止子代理".into()),
                rec.last_error.clone(),
            );
            if let Some(a) = app {
                emit_subagent_event(a, "stopped", &rec);
            }
        }
        stopped_count
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_background_turn(
        self: &'static Arc<Self>,
        app: AppHandle,
        pool: Arc<RuntimePool>,
        subagent_id: String,
        turn_id: u64,
        call_id: String,
        prompt: String,
        depth: u8,
        session_chain: Vec<String>,
        tool_call_id: Option<String>,
        timeout_sec: u64,
        model: Option<String>,
        claude_max_budget_usd: Option<f64>,
        cancel_token: CancellationToken,
        done_notify: Arc<Notify>,
        lease_guard: Option<WriteLeaseGuard>,
    ) {
        let _lease_guard = lease_guard;
        let started_at = now_ms();
        let prompt_preview: String = prompt.trim().chars().take(160).collect();

        let snapshot_meta = {
            let Ok(g) = self.entries.lock() else {
                done_notify.notify_waiters();
                return;
            };
            g.get(&subagent_id).map(|e| {
                (
                    e.record.owner_session_id.clone(),
                    e.record.caller_kind,
                    e.record.target,
                    e.record.mode,
                    e.record.cwd.clone(),
                    e.record.worker_session_id.clone(),
                    e.record.role.clone(),
                )
            })
        };
        let Some((owner_sid, caller_kind, target_kind, mode, cwd, worker_sid, role)) =
            snapshot_meta
        else {
            done_notify.notify_waiters();
            return;
        };

        let preferred_slot = worker_sid.as_deref().and_then(|sid| pool.get_slot(sid));

        let mgr_ref = self;
        let sa_id_obs = subagent_id.clone();
        let app_obs = app.clone();
        let approval_observer: Arc<dyn Fn(bool) + Send + Sync> = Arc::new(move |waiting: bool| {
            let updated = {
                let Ok(mut g) = mgr_ref.entries.lock() else {
                    return;
                };
                let Some(entry) = g.get_mut(&sa_id_obs) else {
                    return;
                };
                if entry.active_turn_id != turn_id || !entry.record.status.is_active() {
                    return;
                }
                entry.record.pending_approval = waiting;
                entry.record.status = if waiting {
                    SubagentStatus::WaitingApproval
                } else {
                    SubagentStatus::Running
                };
                entry.record.updated_at_ms = now_ms();
                entry.record.clone()
            };
            mgr_ref.persist_meta(&updated);
            emit_subagent_event(&app_obs, "status_changed", &updated);
        });

        let req = InvokeRequest {
            call_id: call_id.clone(),
            invoke_kind: "bridge".into(),
            owner_session_id: owner_sid.clone(),
            caller_kind,
            target_kind,
            cwd: cwd.clone(),
            prompt: prompt.clone(),
            access_mode: mode.to_access_mode(),
            model,
            depth,
            session_chain,
            tool_call_id: tool_call_id.clone(),
            timeout_sec,
            claude_max_budget_usd,
            cancel_token,
            emit_bridge_events: true,
            subagent_id: Some(subagent_id.clone()),
            preferred_slot,
            approval_observer: Some(approval_observer),
        };

        let res = invoke_agent(&app, &pool, req).await;
        let finished_at = now_ms();

        match &res {
            Ok(out) => {
                save_bridge_history_record(&BridgeHistoryRecord {
                    call_id: out.call_id.clone(),
                    kind: "bridge".into(),
                    owner_session_id: owner_sid.clone(),
                    worker_session_id: out.worker_session_id.clone(),
                    caller_kind,
                    target_kind,
                    mode: out.mode,
                    tool_call_id: tool_call_id.clone(),
                    prompt,
                    prompt_preview,
                    reply: out.reply.clone(),
                    truncated: out.truncated,
                    tool_summary: out.tool_summary.clone(),
                    usage: out.usage.clone(),
                    duration_ms: out.duration_ms,
                    status: out.status.clone(),
                    error: out.error.clone(),
                    started_at,
                    finished_at,
                });
            }
            Err(err) => {
                let dur = finished_at.saturating_sub(started_at);
                emit_bridge_failure(&app, &call_id, &owner_sid, target_kind, dur, err);
                save_bridge_history_record(&BridgeHistoryRecord {
                    call_id: call_id.clone(),
                    kind: "bridge".into(),
                    owner_session_id: owner_sid.clone(),
                    worker_session_id: worker_sid.unwrap_or_default(),
                    caller_kind,
                    target_kind,
                    mode: mode.to_access_mode(),
                    tool_call_id,
                    prompt,
                    prompt_preview,
                    reply: String::new(),
                    truncated: false,
                    tool_summary: Vec::new(),
                    usage: None,
                    duration_ms: dur,
                    status: "error".into(),
                    error: Some(err.clone()),
                    started_at,
                    finished_at,
                });
            }
        }

        let (updated_record, receipt_opt) =
            self.finalize_turn_result(&subagent_id, turn_id, role, finished_at, started_at, res);
        done_notify.notify_waiters();

        if let Some(rec) = updated_record {
            self.persist_meta(&rec);
            self.append_event(
                &rec.owner_session_id,
                &rec.subagent_id,
                "turn_finished",
                rec.status,
                rec.turn_count,
                None,
                rec.last_error.clone(),
            );
            emit_subagent_event(&app, "turn_finished", &rec);
        }
        if let Some(receipt) = receipt_opt {
            global_wakeup_coordinator().enqueue_receipt(&owner_sid, receipt);
        }
    }

    fn finalize_turn_result(
        &self,
        subagent_id: &str,
        turn_id: u64,
        role: Option<String>,
        finished_at: u64,
        started_at: u64,
        res: Result<InvokeOutput, String>,
    ) -> (Option<SubagentRecord>, Option<ParentInboxEntry>) {
        // 若有新 full_reply，在锁外先落盘 output.md（需 owner_session_id）
        let owner_sid_opt = {
            let Ok(g) = self.entries.lock() else {
                return (None, None);
            };
            g.get(subagent_id).map(|e| e.record.owner_session_id.clone())
        };
        let persisted_output_path = match (&owner_sid_opt, &res) {
            (Some(owner), Ok(out)) if !out.full_reply.is_empty() => {
                self.persist_output(owner, subagent_id, &out.full_reply)
            }
            _ => None,
        };

        let Ok(mut g) = self.entries.lock() else {
            return (None, None);
        };
        let Some(entry) = g.get_mut(subagent_id) else {
            return (None, None);
        };

        let suppressed = entry.superseded_turns.remove(&turn_id);
        if entry.active_turn_id == turn_id {
            entry.active_cancel = None;
            entry.in_flight_done = None;
        }

        match res {
            Ok(out) => {
                let new_status = if suppressed {
                    SubagentStatus::Cancelled
                } else {
                    match out.status.as_str() {
                        "ok" => SubagentStatus::Completed,
                        "timeout" => SubagentStatus::TimedOut,
                        "cancelled" => SubagentStatus::Cancelled,
                        _ => SubagentStatus::Failed,
                    }
                };
                if !out.worker_session_id.is_empty() && !suppressed {
                    entry.record.worker_session_id = Some(out.worker_session_id.clone());
                }
                if out.remote_session_id.is_some() {
                    entry.record.remote_session_id = out.remote_session_id.clone();
                }
                if out.native_session_path.is_some() {
                    entry.record.native_session_path = out.native_session_path.clone();
                }
                if let Some(p) = persisted_output_path {
                    entry.record.output_path = Some(p);
                }
                if !out.full_reply.is_empty() {
                    entry.record.latest_output = out.full_reply.clone();
                }
                entry.record.recent_tools = out.tool_summary.clone();
                if let Some(u) = out.usage.clone() {
                    merge_usage(&mut entry.record.total_usage, u);
                }
                entry.record.last_duration_ms = Some(out.duration_ms);
                entry.record.last_error = out.error.clone();
                entry.record.pending_approval = false;
                entry.record.status = new_status;
                entry.record.updated_at_ms = finished_at;

                let receipt = if !suppressed && new_status != SubagentStatus::Cancelled {
                    Some(ParentInboxEntry {
                        receipt_id: format!("rcpt_{}_{}", finished_at, &generate_instance_token()[..6]),
                        subagent_id: entry.record.subagent_id.clone(),
                        target: entry.record.target,
                        role,
                        mode: entry.record.mode,
                        status: new_status,
                        turn_count: entry.record.turn_count,
                        duration_ms: out.duration_ms,
                        summary_text: out.full_reply.clone(),
                        truncated: out.truncated,
                        output_chars: out.full_reply.chars().count(),
                        output_path: entry.record.output_path.clone(),
                        branch: entry.record.branch.clone(),
                        worktree_path: entry.record.worktree_path.clone(),
                        tool_summary: out.tool_summary,
                        error: out.error,
                        created_at_ms: finished_at,
                    })
                } else {
                    None
                };
                (Some(entry.record.clone()), receipt)
            }
            Err(err) => {
                let dur = finished_at.saturating_sub(started_at);
                let new_status = if suppressed {
                    SubagentStatus::Cancelled
                } else {
                    SubagentStatus::Failed
                };
                entry.record.status = new_status;
                entry.record.pending_approval = false;
                entry.record.last_duration_ms = Some(dur);
                entry.record.last_error = Some(err.clone());
                entry.record.updated_at_ms = finished_at;

                let receipt = if !suppressed {
                    Some(ParentInboxEntry {
                        receipt_id: format!("rcpt_{}_{}", finished_at, &generate_instance_token()[..6]),
                        subagent_id: entry.record.subagent_id.clone(),
                        target: entry.record.target,
                        role,
                        mode: entry.record.mode,
                        status: new_status,
                        turn_count: entry.record.turn_count,
                        duration_ms: dur,
                        summary_text: String::new(),
                        truncated: false,
                        output_chars: 0,
                        output_path: entry.record.output_path.clone(),
                        branch: entry.record.branch.clone(),
                        worktree_path: entry.record.worktree_path.clone(),
                        tool_summary: Vec::new(),
                        error: Some(err),
                        created_at_ms: finished_at,
                    })
                } else {
                    None
                };
                (Some(entry.record.clone()), receipt)
            }
        }
    }
}

pub fn global_subagent_manager() -> &'static Arc<SubagentManager> {
    static INSTANCE: OnceLock<Arc<SubagentManager>> = OnceLock::new();
    INSTANCE.get_or_init(|| Arc::new(SubagentManager::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed_record(mgr: &SubagentManager, id: &str, owner: &str, status: SubagentStatus, output: &str) {
        let out_path = if !output.is_empty() {
            mgr.persist_output(owner, id, output)
        } else {
            None
        };
        let rec = SubagentRecord {
            subagent_id: id.to_string(),
            owner_session_id: owner.to_string(),
            caller_kind: AgentKind::Claude,
            target: AgentKind::Codex,
            role: Some("reviewer".into()),
            mode: SubagentMode::ReadOnly,
            status,
            cwd: ".".into(),
            worker_session_id: Some(format!("worker_{id}")),
            remote_session_id: None,
            native_session_path: None,
            repo_root: None,
            base_commit: None,
            branch: None,
            worktree_path: None,
            worktree_merged: false,
            worktree_cleaned: false,
            output_path: out_path,
            latest_output: output.to_string(),
            recent_tools: Vec::new(),
            total_usage: None,
            last_duration_ms: Some(150),
            turn_count: 1,
            last_error: None,
            pending_approval: false,
            created_at_ms: 100,
            updated_at_ms: 200,
        };
        mgr.persist_meta(&rec);
        let mut g = mgr.entries.lock().unwrap();
        g.insert(
            id.to_string(),
            SubagentEntry {
                record: rec,
                active_cancel: None,
                active_turn_id: 1,
                superseded_turns: HashSet::new(),
                in_flight_done: None,
            },
        );
    }

    #[test]
    fn inspect_enforces_owner_isolation_and_paginates_long_output() {
        let mgr = SubagentManager::with_storage_root(None);
        let lines: Vec<String> = (0..120).map(|i| format!("line-{i}")).collect();
        seed_record(&mgr, "sa_1", "owner_a", SubagentStatus::Completed, &lines.join("\n"));

        let err = mgr.inspect_subagent("owner_b", "sa_1", None, None).unwrap_err();
        assert_eq!(err.0, 403);

        let page = mgr
            .inspect_subagent("owner_a", "sa_1", Some(10), Some(5))
            .unwrap();
        assert_eq!(page["totalLines"], 120);
        assert_eq!(page["startLine"], 10);
        assert_eq!(page["endLine"], 15);
        assert_eq!(
            page["tailOutput"].as_str().unwrap(),
            "line-10\nline-11\nline-12\nline-13\nline-14"
        );

        let tail = mgr.inspect_subagent("owner_a", "sa_1", None, Some(3)).unwrap();
        assert_eq!(tail["startLine"], 117);
        assert_eq!(tail["endLine"], 120);
        assert_eq!(tail["tailOutput"].as_str().unwrap(), "line-117\nline-118\nline-119");
    }

    #[test]
    fn finalize_turn_result_creates_receipt_unless_superseded() {
        let mgr = SubagentManager::with_storage_root(None);
        seed_record(&mgr, "sa_ok", "owner_a", SubagentStatus::Running, "");
        let out = InvokeOutput {
            call_id: "bc_1".into(),
            target_kind: AgentKind::Codex,
            worker_session_id: "w_1".into(),
            mode: AccessMode::ReadOnly,
            status: "ok".into(),
            reply: "short".into(),
            full_reply: "full-untruncated-reply".into(),
            remote_session_id: None,
            native_session_path: None,
            truncated: false,
            tool_summary: vec![],
            usage: None,
            duration_ms: 500,
            error: None,
        };
        let (rec, rcpt) = mgr.finalize_turn_result("sa_ok", 1, Some("rev".into()), 999, 499, Ok(out));
        let rec = rec.unwrap();
        assert_eq!(rec.status, SubagentStatus::Completed);
        assert_eq!(rec.latest_output, "full-untruncated-reply");
        assert!(rcpt.is_some());

        seed_record(&mgr, "sa_sup", "owner_a", SubagentStatus::Running, "");
        mgr.entries
            .lock()
            .unwrap()
            .get_mut("sa_sup")
            .unwrap()
            .superseded_turns
            .insert(1);
        let (_, rcpt_sup) =
            mgr.finalize_turn_result("sa_sup", 1, None, 999, 499, Err("cancelled".into()));
        assert!(rcpt_sup.is_none());
    }

    #[test]
    fn persists_long_output_and_converts_ghost_running_to_interrupted_on_reload() {
        let dir = std::env::temp_dir().join(format!("kitsune-sa-persist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        // 超过 22,000 字符的长产物（突破 16K 限制）
        let long_lines: Vec<String> = (0..600)
            .map(|i| format!("row-{i:04}: {}", "x".repeat(32)))
            .collect();
        let long_output = long_lines.join("\n");
        assert!(long_output.chars().count() > 22_000);

        let mgr1 = SubagentManager::with_storage_root(Some(dir.clone()));
        seed_record(&mgr1, "sa_long", "sess_r", SubagentStatus::Completed, &long_output);
        mgr1.append_event(
            "sess_r",
            "sa_long",
            "turn_finished",
            SubagentStatus::Completed,
            1,
            None,
            None,
        );
        // 模拟一条在崩溃/重启前还停留在 Running 的幽灵记录
        seed_record(&mgr1, "sa_ghost", "sess_r", SubagentStatus::Running, "");

        // 模拟应用重启：新建 SubagentManager 从同目录恢复
        let mgr2 = SubagentManager::with_storage_root(Some(dir.clone()));
        let restored = mgr2.list_for_owner("sess_r");
        assert_eq!(restored.len(), 2);

        let ghost = restored
            .iter()
            .find(|r| r.subagent_id == "sa_ghost")
            .unwrap();
        assert_eq!(ghost.status, SubagentStatus::Interrupted);

        // 验证分页读取可完整取回 >22,000 字符产物的任意段落（含第 550 行以后）
        let page = mgr2
            .inspect_subagent("sess_r", "sa_long", Some(550), Some(10))
            .unwrap();
        assert_eq!(page["totalLines"], 600);
        assert!(page["outputPath"].as_str().unwrap().ends_with("output.md"));
        assert!(page["tailOutput"].as_str().unwrap().contains("row-0559:"));

        let detail = mgr2.read_detail("sa_long", 20).unwrap();
        assert!(detail["fullOutput"].as_str().unwrap().chars().count() > 22_000);
        assert_eq!(detail["events"].as_array().unwrap().len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
