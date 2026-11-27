//! 跨后端统一调用器 (`AgentInvoker`):
//! - 供场景 2a（显式召唤）、场景 2b（自主桥接）与场景 1（群聊）共用；
//! - 严格遵循「一 Worker 一轮」与「先订阅后发 prompt」防丢帧铁律；
//! - 取消或超时后限时等待 2s 终态，未归位立即杀进程树重建，杜绝迟到事件串流；
//! - 只读模式下宿主侧自动拒绝任何 `PermissionRequest`，形成第二道安全防线。

use crate::agents_config::load_agents_config;
use crate::backends::acp::{AcpBackend, AcpLaunchSpec};
use crate::backends::claude::ClaudeBackend;
use crate::backends::codex::CodexBackend;
use crate::backends::pi::PiBackend;
use crate::backends::{
    AccessMode, AgentKind, AgentRuntime, MessageUsage, SpawnOptions, UnifiedEvent,
};
use crate::runtime::pool::{
    generate_instance_token, stop_evicted_slots, RuntimePool, SessionRole, SessionSlot,
    TokenBinding,
};
use crate::runtime::registry::{global_registry, OrchestratedKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// 返回给调用方 LLM / 卡片摘要的默认软裁剪上限（字符数）。
pub const DEFAULT_REPLY_CHAR_LIMIT: usize = 16_000;
/// 取消/超时后等待 `TurnSettled` 的最长时间，超时直接销毁重建 Worker。
const ABORT_SETTLE_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCountSummary {
    pub name: String,
    pub count: u32,
}

#[derive(Debug, Clone)]
pub struct InvokeRequest {
    pub call_id: String,
    /// `"summon"` | `"bridge"` | `"room"`
    pub invoke_kind: String,
    pub owner_session_id: String,
    pub caller_kind: AgentKind,
    pub target_kind: AgentKind,
    pub cwd: String,
    pub prompt: String,
    pub access_mode: AccessMode,
    pub model: Option<String>,
    pub depth: u8,
    pub session_chain: Vec<String>,
    pub tool_call_id: Option<String>,
    pub timeout_sec: u64,
    pub claude_max_budget_usd: Option<f64>,
    pub cancel_token: CancellationToken,
    pub emit_bridge_events: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokeOutput {
    pub call_id: String,
    pub target_kind: AgentKind,
    pub worker_session_id: String,
    pub mode: AccessMode,
    pub status: String, // "ok" | "error" | "timeout" | "cancelled"
    pub reply: String,
    pub truncated: bool,
    pub tool_summary: Vec<ToolCountSummary>,
    pub usage: Option<MessageUsage>,
    pub duration_ms: u64,
    pub error: Option<String>,
}

/// 按字符数安全裁剪超长文本（保留头 65% + 尾 30% + 截断提示）。
pub fn truncate_reply(text: &str, max_chars: usize, call_id: &str) -> (String, bool) {
    let total_chars = text.chars().count();
    if total_chars <= max_chars || max_chars < 200 {
        return (text.to_string(), false);
    }
    let head_len = (max_chars * 65) / 100;
    let tail_len = (max_chars * 30) / 100;
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text
        .chars()
        .skip(total_chars.saturating_sub(tail_len))
        .collect();
    let out = format!(
        "{head}\n\n... [已截断：原始长度 {total_chars} 字符，完整过程可在检查器「代理」页签查看 ({call_id})] ...\n\n{tail}"
    );
    (out, true)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct BusyGuard {
    slot: Arc<SessionSlot>,
}

impl BusyGuard {
    fn acquire(slot: Arc<SessionSlot>, cancel: CancellationToken) -> Result<Self, String> {
        if slot
            .busy
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_err()
        {
            return Err("目标 Worker 正忙，请稍后重试".into());
        }
        slot.touch();
        if let Ok(mut g) = slot.active_cancel.lock() {
            *g = Some(cancel);
        }
        Ok(Self { slot })
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.slot.active_cancel.lock() {
            *g = None;
        }
        self.slot.set_busy(false);
    }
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

/// 按 Stage 1 实测能力矩阵为被调 Worker 启动隔离进程并入池。
pub async fn spawn_worker_slot(
    app: &AppHandle,
    pool: &Arc<RuntimePool>,
    req: &InvokeRequest,
) -> Result<Arc<SessionSlot>, String> {
    let cfg = load_agents_config();
    let ts = now_ms();
    let worker_sid = format!(
        "worker_{}_{}_{}",
        req.target_kind.badge().to_ascii_lowercase(),
        ts,
        &req.call_id[req.call_id.len().saturating_sub(6)..]
    );
    let runtime_id = format!("rt_{worker_sid}");
    let instance_token = generate_instance_token();
    let is_readonly = req.access_mode == AccessMode::ReadOnly;
    let bridge_url = pool.bridge_base_url();

    let mut chain = req.session_chain.clone();
    if !chain.contains(&worker_sid) {
        chain.push(worker_sid.clone());
    }
    let role = SessionRole::BridgeWorker {
        owner_session_id: req.owner_session_id.clone(),
        depth: req.depth,
        session_chain: chain,
        access_mode: req.access_mode,
    };

    // 先登记 TokenBinding，确保子进程启动瞬间（如 Pi session_start）即可命中权威只读策略
    pool.register_token(
        instance_token.clone(),
        TokenBinding {
            runtime_id: runtime_id.clone(),
            session_id: worker_sid.clone(),
            agent_kind: req.target_kind,
            cwd: req.cwd.clone(),
            role: role.clone(),
            access_mode: req.access_mode,
            confine_to_cwd: is_readonly,
            bridge_enabled: false, // 深度 >= 1 的 Worker 永不开启桥接工具
        },
    );

    let opts = SpawnOptions {
        access_mode: req.access_mode,
        ephemeral: true,
        confine_to_cwd: is_readonly,
        bridge_url,
        instance_token: Some(instance_token.clone()),
        claude_max_budget_usd: req.claude_max_budget_usd,
        codex_extra_config_args: if is_readonly {
            vec!["-c".into(), "mcp_servers={}".into()]
        } else {
            Vec::new()
        },
        ..Default::default()
    };

    let sink = pool.event_hub.sink(worker_sid.clone());
    let spawn_res: Result<(AgentRuntime, Option<String>, Option<String>, Option<String>), String> =
        match req.target_kind {
            AgentKind::Pi => {
                // consult Worker 不复用 PiWarmPool，直接硬隔离启动
                let pi = PiBackend::spawn(
                    sink,
                    req.cwd.clone(),
                    None,
                    req.model.clone(),
                    cfg.pi_path.clone(),
                    opts,
                )
                .await?;
                Ok((AgentRuntime::Pi(pi), None, None, None))
            }
            AgentKind::Claude => {
                let mode = if is_readonly {
                    "dontAsk".to_string()
                } else {
                    cfg.claude_default_permission_mode.clone()
                };
                let claude = ClaudeBackend::spawn(
                    sink,
                    req.cwd.clone(),
                    req.model.clone(),
                    Some(mode),
                    None,
                    None,
                    cfg.claude_path.clone(),
                    opts,
                )
                .await?;
                Ok((AgentRuntime::Claude(claude), None, None, None))
            }
            AgentKind::Codex => {
                let mode = if is_readonly {
                    "read-only".to_string()
                } else {
                    cfg.codex_default_permission_mode.clone()
                };
                let codex = CodexBackend::spawn(
                    sink,
                    req.cwd.clone(),
                    req.model.clone(),
                    Some(mode),
                    None,
                    cfg.codex_path.clone(),
                    opts,
                    None,
                )
                .await?;
                let tid = codex.thread_id().to_string();
                let sp = codex.session_path().await;
                Ok((AgentRuntime::Codex(codex), Some(tid.clone()), Some(tid), sp))
            }
            AgentKind::Agy => {
                let mut acp = AcpBackend::spawn(
                    sink,
                    req.cwd.clone(),
                    AcpLaunchSpec::agy(cfg.agy_path.clone()),
                    None,
                    opts,
                )
                .await?;
                // Stage 1 实测纠偏：Agy 只读必须显式切入 plan 模式！
                if is_readonly {
                    if let Err(e) = acp.set_permission_mode("plan".to_string()).await {
                        let _ = acp.stop().await;
                        return Err(format!("Agy 切换只读 plan 模式失败: {e}"));
                    }
                }
                if let Some(ref m) = req.model {
                    if !m.trim().is_empty() {
                        let _ = acp.set_model(String::new(), m.clone()).await;
                    }
                }
                let sp = acp.session_path();
                let rid = Some(acp.acp_session_id().to_string());
                Ok((AgentRuntime::Acp(acp), None, rid, sp))
            }
        };

    let (runtime, codex_tid, remote_id, session_path) = match spawn_res {
        Ok(v) => v,
        Err(e) => {
            pool.remove_token(&instance_token);
            return Err(e);
        }
    };

    // Agy 等仍会在本地落盘的 Worker 写入编排登记表，过滤侧栏单聊污染
    if remote_id.is_some() || session_path.is_some() {
        global_registry().register(
            worker_sid.clone(),
            req.target_kind,
            remote_id,
            session_path,
            OrchestratedKind::BridgeWorker,
            req.owner_session_id.clone(),
        );
    }

    let slot = Arc::new(SessionSlot {
        session_id: worker_sid,
        runtime_id,
        instance_token: Some(instance_token),
        agent_kind: req.target_kind,
        cwd: req.cwd.clone(),
        role,
        runtime: Arc::new(Mutex::new(runtime)),
        busy: AtomicBool::new(false),
        last_active: std::sync::RwLock::new(Instant::now()),
        active_cancel: std::sync::Mutex::new(None),
        codex_thread_id: codex_tid,
    });

    let victims = pool.insert_slot_and_plan_eviction(Arc::clone(&slot));
    if !victims.is_empty() {
        stop_evicted_slots(app, victims).await;
    }

    Ok(slot)
}

/// 统一执行一次跨 Agent 调用（懒启动/复用 Worker → 订阅 → 发 prompt → 等终态/取消/超时 → 返回结构化结果）。
pub async fn invoke_agent(
    app: &AppHandle,
    pool: &Arc<RuntimePool>,
    req: InvokeRequest,
) -> Result<InvokeOutput, String> {
    let started = Instant::now();
    let started_ms = now_ms();

    // 1. 复用空闲同槽位 Worker 或懒启动新 Worker
    let slot = match pool.find_reusable_worker(
        &req.owner_session_id,
        req.target_kind,
        req.access_mode,
        &req.cwd,
    ) {
        Some(existing) => existing,
        None => spawn_worker_slot(app, pool, &req).await?,
    };
    let worker_sid = slot.session_id.clone();

    let _busy_guard = BusyGuard::acquire(Arc::clone(&slot), req.cancel_token.clone())?;
    pool.register_active_call(
        req.call_id.clone(),
        req.owner_session_id.clone(),
        req.cancel_token.clone(),
    );

    if req.emit_bridge_events {
        let preview: String = req.prompt.trim().chars().take(160).collect();
        let _ = app.emit(
            "bridge_event",
            json!({
                "type": "call_started",
                "callId": req.call_id,
                "kind": req.invoke_kind,
                "ownerSessionId": req.owner_session_id,
                "workerSessionId": worker_sid,
                "callerKind": req.caller_kind,
                "targetKind": req.target_kind,
                "mode": req.access_mode,
                "toolCallId": req.tool_call_id,
                "promptPreview": preview,
                "startedAt": started_ms,
            }),
        );
    }

    // 2. 铁律：必须在 send_prompt 之前完成订阅，防快响应丢首帧！
    let mut sub = pool.event_hub.subscribe(worker_sid.clone());

    let send_res = {
        let mut rt = slot.runtime.lock().await;
        rt.send_prompt(req.prompt.clone(), None).await
    };
    if let Err(e) = send_res {
        pool.unregister_active_call(&req.call_id);
        drop(_busy_guard);
        destroy_slot(pool, &worker_sid).await;
        let out = InvokeOutput {
            call_id: req.call_id.clone(),
            target_kind: req.target_kind,
            worker_session_id: worker_sid,
            mode: req.access_mode,
            status: "error".into(),
            reply: String::new(),
            truncated: false,
            tool_summary: Vec::new(),
            usage: None,
            duration_ms: started.elapsed().as_millis() as u64,
            error: Some(format!("发送提示词失败: {e}")),
        };
        emit_finished(app, &req, &out);
        return Ok(out);
    }

    // 3. 事件主循环：接收关键事件、自动拒批只读审批、监听取消与硬超时
    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    let mut usage: Option<MessageUsage> = None;
    let mut last_error: Option<String> = None;
    let mut status = "ok".to_string();
    let mut needs_destroy = false;

    let deadline = tokio::time::sleep(Duration::from_secs(req.timeout_sec.clamp(10, 600)));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            biased;
            _ = req.cancel_token.cancelled() => {
                status = "cancelled".into();
                last_error = Some("已取消调用".into());
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
            _ = &mut deadline => {
                status = "timeout".into();
                last_error = Some(format!("调用超时 ({}s)", req.timeout_sec));
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
            ev_opt = sub.critical_rx.recv() => {
                let Some(ev) = ev_opt else {
                    status = "error".into();
                    last_error = Some("事件通道意外关闭".into());
                    needs_destroy = true;
                    break;
                };
                match ev {
                    UnifiedEvent::ToolStart { tool_name, .. } => {
                        *tool_counts.entry(tool_name).or_insert(0) += 1;
                    }
                    UnifiedEvent::AssistantEnd { usage: u, error_message, .. } => {
                        if let Some(u) = u {
                            merge_usage(&mut usage, u);
                        }
                        if let Some(err) = error_message {
                            if !err.trim().is_empty() {
                                last_error = Some(err);
                            }
                        }
                    }
                    UnifiedEvent::PermissionRequest { request } => {
                        // Stage 2/3 只读模式第二道防线：宿主侧一律拒绝审批请求
                        if req.access_mode == AccessMode::ReadOnly {
                            let mut rt = slot.runtime.lock().await;
                            let _ = rt
                                .respond_permission(
                                    request.id,
                                    false,
                                    Some("Kitsune 只读咨询模式自动拒绝写/执行权限请求".into()),
                                    None,
                                )
                                .await;
                        }
                    }
                    UnifiedEvent::TurnSettled => {
                        if last_error.is_some() && sub.snapshot_text().0.trim().is_empty() {
                            status = "error".into();
                        }
                        break;
                    }
                    UnifiedEvent::ProcessExit { message, .. } => {
                        status = "error".into();
                        last_error = Some(message);
                        needs_destroy = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
    }

    let (raw_text, acc_truncated_bytes) = sub.snapshot_text();
    drop(sub);
    pool.unregister_active_call(&req.call_id);
    drop(_busy_guard);

    if needs_destroy {
        destroy_slot(pool, &worker_sid).await;
    }

    let (reply, char_truncated) =
        truncate_reply(raw_text.trim(), DEFAULT_REPLY_CHAR_LIMIT, &req.call_id);
    let mut tool_summary: Vec<ToolCountSummary> = tool_counts
        .into_iter()
        .map(|(name, count)| ToolCountSummary { name, count })
        .collect();
    tool_summary.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

    let out = InvokeOutput {
        call_id: req.call_id.clone(),
        target_kind: req.target_kind,
        worker_session_id: worker_sid,
        mode: req.access_mode,
        status,
        reply,
        truncated: char_truncated || acc_truncated_bytes > 0,
        tool_summary,
        usage,
        duration_ms: started.elapsed().as_millis() as u64,
        error: last_error,
    };
    emit_finished(app, &req, &out);
    Ok(out)
}

/// 发送 `abort` 后限时等待 2s 终态；返回 `true` 表示未在限时内归位、必须销毁重建该 Worker。
async fn abort_and_wait_settle(
    slot: &Arc<SessionSlot>,
    sub: &mut crate::runtime::event_hub::EventSubscription,
) -> bool {
    {
        let mut rt = slot.runtime.lock().await;
        let _ = rt.abort().await;
    }
    let settle_wait = async {
        while let Some(ev) = sub.critical_rx.recv().await {
            if matches!(
                ev,
                UnifiedEvent::TurnSettled | UnifiedEvent::ProcessExit { .. }
            ) {
                return matches!(ev, UnifiedEvent::ProcessExit { .. });
            }
        }
        true
    };
    match tokio::time::timeout(ABORT_SETTLE_GRACE, settle_wait).await {
        Ok(exited) => exited,
        Err(_) => true,
    }
}

async fn destroy_slot(pool: &Arc<RuntimePool>, worker_sid: &str) {
    if let Some(removed) = pool.remove_slot(worker_sid) {
        let mut rt = removed.runtime.lock().await;
        let _ = rt.stop().await;
    }
}

fn emit_finished(app: &AppHandle, req: &InvokeRequest, out: &InvokeOutput) {
    if !req.emit_bridge_events {
        return;
    }
    let _ = app.emit(
        "bridge_event",
        json!({
            "type": "call_finished",
            "callId": out.call_id,
            "kind": req.invoke_kind,
            "ownerSessionId": req.owner_session_id,
            "workerSessionId": out.worker_session_id,
            "targetKind": out.target_kind,
            "status": out.status,
            "reply": out.reply,
            "truncated": out.truncated,
            "toolSummary": out.tool_summary,
            "usage": out.usage,
            "durationMs": out.duration_ms,
            "error": out.error,
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_reply_keeps_head_and_tail_on_utf8_boundaries() {
        let short = "你好世界";
        let (s, trunc) = truncate_reply(short, 1000, "bc_1");
        assert!(!trunc);
        assert_eq!(s, short);

        let long = "中".repeat(500);
        let (s2, trunc2) = truncate_reply(&long, 300, "bc_2");
        assert!(trunc2);
        assert!(s2.contains("原始长度 500 字符"));
        assert!(s2.contains("bc_2"));
    }
}
