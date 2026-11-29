//! 异步子代理线程状态机 (`SubagentManager`):
//! - 维护跨 Agent 异步子代理实体 `SubagentRecord` 与生命周期状态转换；
//! - `spawn_subagent` 校验护栏与写租约后毫秒级返回 `subagentId`，实际执行走异步后台轮次；
//! - 支持多轮续聊 (`send_message`)、运行中 `steer` 或 `interrupt: true` 中断重发、分页检查输出；
//! - 子代理完成/失败/超时自动向 `ParentWakeupCoordinator` 投递回执，不靠 LLM 轮询。

use crate::backends::{AccessMode, AgentKind, MessageUsage};
use crate::bridge::config::{agent_kind_key, load_bridge_config};
use crate::bridge::history::{save_bridge_history_record, BridgeHistoryRecord};
use crate::runtime::invoker::{invoke_agent, InvokeOutput, InvokeRequest, ToolCountSummary};
use crate::runtime::pool::{generate_instance_token, RuntimePool};
use crate::runtime::wakeup::{global_wakeup_coordinator, ParentInboxEntry};
use crate::runtime::write_lease::{global_write_leases, LeaseHolder, WriteLeaseGuard};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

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
    pub role: Option<String>,
    pub mode: SubagentMode,
    pub status: SubagentStatus,
    pub cwd: String,
    pub worker_session_id: Option<String>,
    pub remote_session_id: Option<String>,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub output_path: Option<String>,
    pub latest_output: String,
    pub recent_tools: Vec<ToolCountSummary>,
    pub total_usage: Option<MessageUsage>,
    pub last_duration_ms: Option<u64>,
    pub turn_count: u32,
    pub last_error: Option<String>,
    pub pending_approval: bool,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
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
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn count_active_for_owner(&self, owner_session_id: &str) -> usize {
        let Ok(g) = self.entries.lock() else {
            return 0;
        };
        g.values()
            .filter(|e| e.record.owner_session_id == owner_session_id && e.record.status.is_active())
            .count()
    }

    pub fn list_for_owner(&self, owner_session_id: &str) -> Vec<SubagentRecord> {
        let Ok(g) = self.entries.lock() else {
            return Vec::new();
        };
        let mut out: Vec<SubagentRecord> = g
            .values()
            .filter(|e| e.record.owner_session_id == owner_session_id)
            .map(|e| e.record.clone())
            .collect();
        out.sort_by_key(|r| r.created_at_ms);
        out
    }

    /// 异步创建一个后台子代理并立即返回句柄（不阻塞等待推理完成）。
    pub fn spawn_subagent(
        self: &'static Arc<Self>,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        params: SpawnSubagentParams,
    ) -> Result<Value, (u16, String)> {
        if params.mode == SubagentMode::Worktree {
            return Err((
                400,
                "mode='worktree' 隔离与自动合并闭环将在阶段 3 启用；当前请使用 mode='read_only'（默认只读）或 mode='shared_write'（同工作区互斥写入）。".into(),
            ));
        }

        let ts = now_ms();
        let subagent_id = format!("sa_{}_{}", ts, &generate_instance_token()[..6]);
        let call_id = format!("bc_{}_{}", ts, &generate_instance_token()[..8]);

        let lease_guard = if params.mode == SubagentMode::SharedWrite {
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
            match global_write_leases().acquire_or_transfer_from_parent(
                &params.cwd,
                &params.owner_session_id,
                holder,
            ) {
                Ok(g) => Some(g),
                Err(e) => return Err((409, e)),
            }
        } else {
            None
        };

        let cancel_token = CancellationToken::new();
        let done_notify = Arc::new(Notify::new());
        let turn_id = 1u64;

        let record = SubagentRecord {
            subagent_id: subagent_id.clone(),
            owner_session_id: params.owner_session_id.clone(),
            caller_kind: params.caller_kind,
            target: params.target_kind,
            role: params.role.clone(),
            mode: params.mode,
            status: SubagentStatus::Running,
            cwd: params.cwd.clone(),
            worker_session_id: None,
            remote_session_id: None,
            branch: None,
            worktree_path: None,
            output_path: None,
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
            "notice": "Subagent started asynchronously in background. Do NOT poll kitsune_inspect_agent in a loop; end your turn or continue independent work, and Kitsune will wake you automatically when it finishes or needs attention.",
        }))
    }

    /// 向已有子代理发送后续消息（支持空闲/终态续聊、Pi/Codex 运行中 steer、或 `interrupt: true` 中断重发）。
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
        enum Action {
            Steer {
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
            if entry.record.owner_session_id != owner_session_id {
                return Err((403, "无权操作其他会话派生的子代理".into()));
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
                worker_sid,
                turn_count,
                target,
            } => {
                let Some(slot) = pool.get_slot(&worker_sid) else {
                    return Err((409, "子代理槽位暂不可用，请稍后重试或传 interrupt: true".into()));
                };
                let mut rt = slot.runtime.lock().await;
                rt.steer(message, None)
                    .await
                    .map_err(|e| (500, format!("向运行中子代理插话失败: {e}")))?;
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

        // 启动下一轮之前先准备必要参数并在同步锁内登记新一轮状态
        let cfg = load_bridge_config();
        let ts = now_ms();
        let call_id = format!("bc_{}_{}", ts, &generate_instance_token()[..8]);

        let (
            caller_kind,
            target_kind,
            mode,
            cwd,
            prev_output,
            prev_turn_count,
        ) = {
            let g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if entry.record.status.is_active() {
                return Err((
                    409,
                    "上一轮中断尚未归位，请稍后重试发送消息。".into(),
                ));
            }
            (
                entry.record.caller_kind,
                entry.record.target,
                entry.record.mode,
                entry.record.cwd.clone(),
                entry.record.latest_output.clone(),
                entry.record.turn_count,
            )
        };

        let lease_guard = if mode == SubagentMode::SharedWrite {
            let holder = LeaseHolder::BridgeExecute {
                owner_session_id: owner_session_id.to_string(),
                call_id: call_id.clone(),
                target_session_id: subagent_id.to_string(),
                label: format!(
                    "{} → {} ({})",
                    caller_kind.badge(),
                    target_kind.badge(),
                    subagent_id
                ),
            };
            match global_write_leases().acquire_or_transfer_from_parent(&cwd, owner_session_id, holder)
            {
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

        emit_subagent_event(app, "updated", &updated_record);

        // 若原进程已被空闲回收或因超时/中断销毁，自动注入上一轮摘要前缀平滑续接上下文
        let effective_prompt = if !has_live_slot && !prev_output.trim().is_empty() {
            let preview: String = prev_output.trim().chars().take(2400).collect();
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
        let owner_c = owner_session_id.to_string();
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

    /// 检查单个子代理状态并按行分页读取输出（突破 16K 截断）。
    pub fn inspect_subagent(
        &self,
        owner_session_id: &str,
        subagent_id: &str,
        offset_lines: Option<usize>,
        tail_lines: Option<usize>,
    ) -> Result<Value, (u16, String)> {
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
        let rec = &entry.record;
        let window = tail_lines.unwrap_or(80).clamp(1, 400);
        let lines: Vec<&str> = if rec.latest_output.is_empty() {
            Vec::new()
        } else {
            rec.latest_output.lines().collect()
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

    /// 显式停止单个子代理并释放槽位资源（不向 `ParentInbox` 触发唤醒）。
    pub async fn stop_subagent(
        &self,
        app: &AppHandle,
        pool: &Arc<RuntimePool>,
        owner_session_id: &str,
        subagent_id: &str,
    ) -> Result<Value, (u16, String)> {
        let (cancel, worker_sid, updated_record) = {
            let mut g = self
                .entries
                .lock()
                .map_err(|_| (500, "子代理管理器锁异常".to_string()))?;
            let Some(entry) = g.get_mut(subagent_id) else {
                return Err((404, format!("子代理 {subagent_id} 不存在")));
            };
            if entry.record.owner_session_id != owner_session_id {
                return Err((403, "无权停止其他会话派生的子代理".into()));
            }
            let turn = entry.active_turn_id;
            entry.superseded_turns.insert(turn);
            let cancel = entry.active_cancel.take();
            let worker_sid = entry.record.worker_session_id.take();
            if entry.record.status.is_active() {
                entry.record.status = SubagentStatus::Cancelled;
                entry.record.pending_approval = false;
                entry.record.last_error = Some("已由主会话停止".into());
                entry.record.updated_at_ms = now_ms();
            }
            (cancel, worker_sid, entry.record.clone())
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
        emit_subagent_event(app, "stopped", &updated_record);

        Ok(json!({
            "subagentId": subagent_id,
            "status": updated_record.status.as_str(),
            "stopped": true,
        }))
    }

    /// 停止指定父会话拥有的全部子代理（供 UI「全部停止」及 `stop_session` 调用）。
    pub async fn stop_all_for_owner(
        &self,
        app: Option<&AppHandle>,
        pool: &Arc<RuntimePool>,
        owner_session_id: &str,
    ) -> u32 {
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
        let mut g = mgr.entries.lock().unwrap();
        g.insert(
            id.to_string(),
            SubagentEntry {
                record: SubagentRecord {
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
                    branch: None,
                    worktree_path: None,
                    output_path: None,
                    latest_output: output.to_string(),
                    recent_tools: Vec::new(),
                    total_usage: None,
                    last_duration_ms: Some(150),
                    turn_count: 1,
                    last_error: None,
                    pending_approval: false,
                    created_at_ms: 100,
                    updated_at_ms: 200,
                },
                active_cancel: None,
                active_turn_id: 1,
                superseded_turns: HashSet::new(),
                in_flight_done: None,
            },
        );
    }

    #[test]
    fn inspect_enforces_owner_isolation_and_paginates_long_output() {
        let mgr = SubagentManager::new();
        let lines: Vec<String> = (0..120).map(|i| format!("line-{i}")).collect();
        seed_record(&mgr, "sa_1", "owner_a", SubagentStatus::Completed, &lines.join("\n"));

        // 跨会话越权查看被拒
        let err = mgr.inspect_subagent("owner_b", "sa_1", None, None).unwrap_err();
        assert_eq!(err.0, 403);

        // 指定 offsetLines + tailLines 精确翻页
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

        // 默认末尾窗口
        let tail = mgr.inspect_subagent("owner_a", "sa_1", None, Some(3)).unwrap();
        assert_eq!(tail["startLine"], 117);
        assert_eq!(tail["endLine"], 120);
        assert_eq!(tail["tailOutput"].as_str().unwrap(), "line-117\nline-118\nline-119");
    }

    #[test]
    fn finalize_turn_result_creates_receipt_unless_superseded() {
        let mgr = SubagentManager::new();
        seed_record(&mgr, "sa_ok", "owner_a", SubagentStatus::Running, "");
        let out = InvokeOutput {
            call_id: "bc_1".into(),
            target_kind: AgentKind::Codex,
            worker_session_id: "w_1".into(),
            mode: AccessMode::ReadOnly,
            status: "ok".into(),
            reply: "short".into(),
            full_reply: "full-untruncated-reply".into(),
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

        // 若该轮次被 stop/interrupt 取代，则不产生回执以免误唤醒父会话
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
}
