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
    AccessMode, AgentKind, AgentRuntime, DelegatedOrigin, MessageUsage, SpawnOptions,
    UnifiedEvent, UserPromptResponse,
};
use crate::runtime::pool::{
    generate_instance_token, stop_evicted_slots, RuntimePool, SessionRole, SessionSlot,
    TokenBinding,
};
use crate::runtime::registry::{global_registry, OrchestratedKind};
use crate::runtime::write_lease::{global_delegated_hub, DelegatedKind};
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

#[derive(Clone)]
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
    /// 异步子代理 ID（持久多轮线程为 `Some(...)`，显式召唤为 `None`）
    pub subagent_id: Option<String>,
    /// 多轮续聊时复用已有专属槽位
    pub preferred_slot: Option<Arc<SessionSlot>>,
    /// 审批挂起状态变化回调（供 `SubagentManager` 同步 `WaitingApproval` / `Running`）
    pub approval_observer: Option<Arc<dyn Fn(bool) + Send + Sync>>,
}

impl std::fmt::Debug for InvokeRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InvokeRequest")
            .field("call_id", &self.call_id)
            .field("invoke_kind", &self.invoke_kind)
            .field("owner_session_id", &self.owner_session_id)
            .field("target_kind", &self.target_kind)
            .field("access_mode", &self.access_mode)
            .field("timeout_sec", &self.timeout_sec)
            .field("subagent_id", &self.subagent_id)
            .finish()
    }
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
    #[serde(skip_serializing)]
    pub full_reply: String,
    #[serde(skip_serializing)]
    pub remote_session_id: Option<String>,
    #[serde(skip_serializing)]
    pub native_session_path: Option<String>,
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
        subagent_id: req.subagent_id.clone(),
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

    let is_ephemeral = req.subagent_id.is_none() || is_readonly;
    let opts = SpawnOptions {
        access_mode: req.access_mode,
        ephemeral: is_ephemeral,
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
                // Stage 1 实测纠偏：Agy 只读必须显式切入 plan 模式；可写则应用默认权限模式
                if is_readonly {
                    if let Err(e) = acp.set_permission_mode("plan".to_string()).await {
                        let _ = acp.stop().await;
                        return Err(format!("Agy 切换只读 plan 模式失败: {e}"));
                    }
                } else {
                    let desired = cfg.agy_default_permission_mode.clone();
                    if acp.current_permission_mode().await.as_deref() != Some(desired.as_str()) {
                        let _ = acp.set_permission_mode(desired).await;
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

    // 1. 优先使用调用方指定的专属槽位；临时召唤可复用空闲同槽位 Worker，持久子代理不跨任务混用
    let slot = if let Some(pref) = req.preferred_slot.clone() {
        pref
    } else if req.subagent_id.is_none() {
        match pool.find_reusable_worker(
            &req.owner_session_id,
            req.target_kind,
            req.access_mode,
            &req.cwd,
        ) {
            Some(existing) => existing,
            None => spawn_worker_slot(app, pool, &req).await?,
        }
    } else {
        spawn_worker_slot(app, pool, &req).await?
    };
    let worker_sid = slot.session_id.clone();

    let _busy_guard = BusyGuard::acquire(Arc::clone(&slot), req.cancel_token.clone())?;
    pool.register_active_call_with_kind(
        req.call_id.clone(),
        req.owner_session_id.clone(),
        req.subagent_id.is_some(),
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
            full_reply: String::new(),
            remote_session_id: None,
            native_session_path: None,
            truncated: false,
            tool_summary: Vec::new(),
            usage: None,
            duration_ms: started.elapsed().as_millis() as u64,
            error: Some(format!("发送提示词失败: {e}")),
        };
        emit_finished(app, &req, &out);
        return Ok(out);
    }

    // 3. 事件主循环：接收关键事件、只读自动拒批 / 可写就地透传审批、无活动超时重置与取消级联拒批
    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    let mut usage: Option<MessageUsage> = None;
    let mut last_error: Option<String> = None;
    let mut status = "ok".to_string();
    let mut needs_destroy = false;
    let mut observed_remote_id: Option<String> = None;
    let mut observed_session_path: Option<String> = None;

    let mut pending_rx = global_delegated_hub().subscribe_pending_count(&worker_sid);
    let mut clock = InactivityClock::new(Duration::from_secs(req.timeout_sec.clamp(5, 3600)));
    let mut was_paused = false;

    loop {
        let paused = *pending_rx.borrow_and_update() > 0;
        if paused != was_paused {
            was_paused = paused;
            if let Some(ref obs) = req.approval_observer {
                obs(paused);
            }
        }
        clock.set_paused(paused);
        let sleep_left = clock.time_left();
        if let Some(left) = sleep_left {
            if left.is_zero() {
                status = "timeout".into();
                last_error = Some(format!(
                    "无活动超时 ({}s 内未收到输出或工具事件)",
                    req.timeout_sec
                ));
                auto_deny_pending_delegated(app, &slot, &worker_sid, "无活动超时自动取消").await;
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
        }

        let timeout_fut = async move {
            match sleep_left {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending::<()>().await,
            }
        };

        tokio::select! {
            biased;
            _ = req.cancel_token.cancelled() => {
                status = "cancelled".into();
                last_error = Some("已取消调用".into());
                auto_deny_pending_delegated(app, &slot, &worker_sid, "任务已取消").await;
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
            _ = timeout_fut => {
                status = "timeout".into();
                last_error = Some(format!(
                    "无活动超时 ({}s 内未收到输出或工具事件)",
                    req.timeout_sec
                ));
                auto_deny_pending_delegated(app, &slot, &worker_sid, "无活动超时自动取消").await;
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
            _ = pending_rx.changed(), if paused => {
                // 待审批数量变化（用户已响应），下一轮循环立即恢复并刷新无活动计时
            }
            Ok(()) = sub.activity_rx.changed() => {
                let _ = *sub.activity_rx.borrow_and_update();
                clock.kick();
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
                        clock.kick();
                        *tool_counts.entry(tool_name).or_insert(0) += 1;
                    }
                    UnifiedEvent::ToolEnd { .. } => {
                        clock.kick();
                    }
                    UnifiedEvent::AssistantEnd { usage: u, error_message, .. } => {
                        clock.kick();
                        if let Some(u) = u {
                            merge_usage(&mut usage, u);
                        }
                        if let Some(err) = error_message {
                            if !err.trim().is_empty() {
                                last_error = Some(err);
                            }
                        }
                    }
                    UnifiedEvent::PermissionRequest { mut request } => {
                        if req.access_mode == AccessMode::ReadOnly {
                            // 只读模式第二道防线：宿主侧一律拒绝审批请求
                            let mut rt = slot.runtime.lock().await;
                            let _ = rt
                                .respond_permission(
                                    request.id,
                                    false,
                                    Some("Kitsune 只读咨询模式自动拒绝写/执行权限请求".into()),
                                    None,
                                )
                                .await;
                        } else {
                            // Stage 5 可写委派：附带来源路由元数据并推送卡片内嵌审批，自动暂停净超时
                            request.origin = Some(DelegatedOrigin {
                                owner_session_id: Some(req.owner_session_id.clone()),
                                target_session_id: worker_sid.clone(),
                                call_id: Some(req.call_id.clone()),
                                room_id: None,
                                member_id: None,
                                route_label: format!(
                                    "{} → {}",
                                    req.caller_kind.badge(),
                                    req.target_kind.badge()
                                ),
                            });
                            global_delegated_hub().register(
                                &worker_sid,
                                request.id.clone(),
                                DelegatedKind::Permission,
                            );
                            let _ = app.emit(
                                "delegated_interaction",
                                json!({
                                    "type": "permission_request",
                                    "request": request,
                                }),
                            );
                        }
                    }
                    UnifiedEvent::UserPrompt { mut request } => {
                        if req.access_mode == AccessMode::ReadOnly {
                            let mut rt = slot.runtime.lock().await;
                            let _ = rt
                                .respond_user_prompt(
                                    request.id,
                                    UserPromptResponse::Cancel {
                                        reason: Some("Kitsune 只读咨询模式自动跳过交互提问".into()),
                                    },
                                )
                                .await;
                        } else {
                            request.origin = Some(DelegatedOrigin {
                                owner_session_id: Some(req.owner_session_id.clone()),
                                target_session_id: worker_sid.clone(),
                                call_id: Some(req.call_id.clone()),
                                room_id: None,
                                member_id: None,
                                route_label: format!(
                                    "{} → {}",
                                    req.caller_kind.badge(),
                                    req.target_kind.badge()
                                ),
                            });
                            global_delegated_hub().register(
                                &worker_sid,
                                request.id.clone(),
                                DelegatedKind::UserPrompt,
                            );
                            let _ = app.emit(
                                "delegated_interaction",
                                json!({
                                    "type": "user_prompt",
                                    "request": request,
                                }),
                            );
                        }
                    }
                    UnifiedEvent::SessionMeta {
                        session_path,
                        remote_session_id,
                        ..
                    } => {
                        if session_path.is_some() {
                            observed_session_path = session_path;
                        }
                        if remote_session_id.is_some() {
                            observed_remote_id = remote_session_id;
                        }
                        if observed_remote_id.is_some() || observed_session_path.is_some() {
                            global_registry().register(
                                worker_sid.clone(),
                                req.target_kind,
                                observed_remote_id.clone(),
                                observed_session_path.clone(),
                                OrchestratedKind::BridgeWorker,
                                req.owner_session_id.clone(),
                            );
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

    if was_paused {
        if let Some(ref obs) = req.approval_observer {
            obs(false);
        }
    }
    clear_pending_delegated_ui(app, &worker_sid);
    global_delegated_hub().cleanup_session(&worker_sid);

    let (raw_text, acc_truncated_bytes) = sub.snapshot_text();
    drop(sub);
    pool.unregister_active_call(&req.call_id);
    drop(_busy_guard);

    if needs_destroy {
        destroy_slot(pool, &worker_sid).await;
    }

    let full_reply = raw_text.trim().to_string();
    let (reply, char_truncated) =
        truncate_reply(&full_reply, DEFAULT_REPLY_CHAR_LIMIT, &req.call_id);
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
        full_reply,
        remote_session_id: observed_remote_id.or_else(|| slot.codex_thread_id.clone()),
        native_session_path: observed_session_path,
        truncated: char_truncated || acc_truncated_bytes > 0,
        tool_summary,
        usage,
        duration_ms: started.elapsed().as_millis() as u64,
        error: last_error,
    };
    emit_finished(app, &req, &out);
    Ok(out)
}

/// 可重置、可暂停的无活动超时时钟（替代固定 600s 总时长死线）：
/// - 只要子代理持续产出输出或工具事件，调用 `kick()` 重置无活动倒计时；
/// - 在等待人工审批/提问期间通过 `set_paused(true)` 冻结，恢复后重新 `kick()`。
pub struct InactivityClock {
    timeout: Duration,
    remaining: Duration,
    active_since: Option<Instant>,
}

impl InactivityClock {
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            remaining: timeout,
            active_since: Some(Instant::now()),
        }
    }

    pub fn kick(&mut self) {
        self.remaining = self.timeout;
        if self.active_since.is_some() {
            self.active_since = Some(Instant::now());
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if paused {
            if let Some(since) = self.active_since.take() {
                self.remaining = self.remaining.saturating_sub(since.elapsed());
            }
        } else if self.active_since.is_none() {
            self.remaining = self.timeout;
            self.active_since = Some(Instant::now());
        }
    }

    pub fn time_left(&self) -> Option<Duration> {
        self.active_since
            .map(|since| self.remaining.saturating_sub(since.elapsed()))
    }
}

/// 可暂停净执行时钟：人工审批/提问期间冻结剩余预算，用户响应后从断点继续计时（群聊轮次共用）。
pub(crate) struct PausableClock {
    remaining: Duration,
    active_since: Option<Instant>,
}

impl PausableClock {
    pub(crate) fn new(total: Duration) -> Self {
        Self {
            remaining: total,
            active_since: Some(Instant::now()),
        }
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        if paused {
            if let Some(since) = self.active_since.take() {
                self.remaining = self.remaining.saturating_sub(since.elapsed());
            }
        } else if self.active_since.is_none() {
            self.active_since = Some(Instant::now());
        }
    }

    pub(crate) fn time_left(&self) -> Option<Duration> {
        self.active_since
            .map(|since| self.remaining.saturating_sub(since.elapsed()))
    }
}

/// 父任务取消或超时时，在 `abort` 前先把所有挂起中的委派审批/提问自动拒批并通知前端清理卡片。
pub(crate) async fn auto_deny_pending_delegated(
    app: &AppHandle,
    slot: &Arc<SessionSlot>,
    worker_sid: &str,
    reason: &str,
) {
    let pending = global_delegated_hub().take_all_for_session(worker_sid);
    if pending.is_empty() {
        return;
    }
    let mut rt = slot.runtime.lock().await;
    for (req_id, kind) in pending {
        match kind {
            DelegatedKind::Permission => {
                let _ = rt
                    .respond_permission(req_id.clone(), false, Some(reason.to_string()), None)
                    .await;
            }
            DelegatedKind::UserPrompt => {
                let _ = rt
                    .respond_user_prompt(
                        req_id.clone(),
                        UserPromptResponse::Cancel {
                            reason: Some(reason.to_string()),
                        },
                    )
                    .await;
            }
        }
        let _ = app.emit(
            "delegated_interaction",
            json!({
                "type": "resolved",
                "targetSessionId": worker_sid,
                "requestId": req_id,
            }),
        );
    }
}

/// 终态/异常退出时清理前端可能残余的未决委派交互卡片。
pub(crate) fn clear_pending_delegated_ui(app: &AppHandle, worker_sid: &str) {
    let pending = global_delegated_hub().take_all_for_session(worker_sid);
    for (req_id, _) in pending {
        let _ = app.emit(
            "delegated_interaction",
            json!({
                "type": "resolved",
                "targetSessionId": worker_sid,
                "requestId": req_id,
            }),
        );
    }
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

    #[tokio::test]
    async fn pausable_clock_freezes_budget_while_waiting_for_approval() {
        let mut clock = PausableClock::new(Duration::from_millis(120));
        tokio::time::sleep(Duration::from_millis(30)).await;
        clock.set_paused(true);
        assert!(clock.time_left().is_none());
        // 暂停时长远超原始总预算，不应触发超时
        tokio::time::sleep(Duration::from_millis(160)).await;
        assert!(clock.time_left().is_none());
        clock.set_paused(false);
        let left = clock.time_left().expect("resumed clock should report time left");
        assert!(
            left > Duration::from_millis(30),
            "expected preserved remaining budget, got {left:?}"
        );
    }

    #[tokio::test]
    async fn inactivity_clock_resets_on_kick_and_freezes_while_paused() {
        let mut clock = InactivityClock::new(Duration::from_millis(80));
        // 连续活跃事件总时长远超单次 80ms 阈值，但每次间隔 < 80ms，不应归零超时
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(35)).await;
            assert!(!clock.time_left().unwrap().is_zero());
            clock.kick();
        }
        // 挂起审批期间超长等待不超时，恢复后重获完整窗口
        clock.set_paused(true);
        assert!(clock.time_left().is_none());
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(clock.time_left().is_none());
        clock.set_paused(false);
        assert!(clock.time_left().unwrap() > Duration::from_millis(40));

        // 真正静默超过 80ms 后归零触发超时
        tokio::time::sleep(Duration::from_millis(95)).await;
        assert!(clock.time_left().unwrap().is_zero());
    }
}
