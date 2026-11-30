//! 场景 1 群聊编排器 (`RoomOrchestrator`):
//! - 成员懒启动 + F10 历史缺失优雅重建 + `registry.rs` 编排登记防侧栏污染；
//! - 多成员并行轮次强制全员切入只读模式（Pi 控制扩展策略、Codex per-turn readOnly+never、Agy plan+拒批、Claude apply_flag_settings）；
//! - 默认建议式接力 (`relay_suggested`)，支持可选自动接力与 `max_hops` 硬封顶；
//! - `turn_generation` + `stop_room_all` 3 秒内并发中止全员。

use crate::agents_config::load_agents_config;
use crate::backends::acp::{AcpBackend, AcpLaunchSpec};
use crate::backends::claude::ClaudeBackend;
use crate::backends::codex::CodexBackend;
use crate::backends::pi::PiBackend;
use crate::backends::{
    AccessMode, AgentKind, AgentRuntime, DelegatedOrigin, MessageUsage, SpawnOptions,
    UnifiedEvent, UserPromptResponse,
};
use crate::rooms::delta::{build_delta_prompt, parse_mentions};
use crate::rooms::store;
use crate::rooms::types::{
    CreateRoomMemberInput, RoomMember, RoomMeta, RoomRoutingConfig, RoomRoutingMode, RoomSummary,
    TranscriptRecord,
};
use crate::runtime::invoker::{
    auto_deny_pending_delegated, clear_pending_delegated_ui, truncate_reply, PausableClock,
    ToolCountSummary, DEFAULT_REPLY_CHAR_LIMIT,
};
use crate::runtime::pool::{
    generate_instance_token, stop_evicted_slots, RuntimePool, SessionRole, SessionSlot,
    TokenBinding,
};
use crate::runtime::registry::{global_registry, OrchestratedKind};
use crate::runtime::write_lease::{
    global_delegated_hub, global_write_leases, DelegatedKind, LeaseHolder,
};
use futures_util::future::join_all;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const ROOM_MEMBER_TIMEOUT_SECS: u64 = 300;
const ABORT_SETTLE_GRACE: Duration = Duration::from_secs(2);

struct RoomRuntimeState {
    turn_generation: AtomicU64,
    active_cancels: std::sync::Mutex<Vec<CancellationToken>>,
}

impl RoomRuntimeState {
    fn new() -> Self {
        Self {
            turn_generation: AtomicU64::new(0),
            active_cancels: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn bump_and_cancel_all(&self) -> (u64, usize) {
        let next_gen = self.turn_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let mut count = 0;
        if let Ok(mut g) = self.active_cancels.lock() {
            for tok in g.drain(..) {
                tok.cancel();
                count += 1;
            }
        }
        (next_gen, count)
    }

    fn current_gen(&self) -> u64 {
        self.turn_generation.load(Ordering::SeqCst)
    }

    fn register_cancel(&self, tok: CancellationToken) {
        if let Ok(mut g) = self.active_cancels.lock() {
            g.push(tok);
        }
    }
}

pub struct RoomOrchestrator {
    states: RwLock<HashMap<String, Arc<RoomRuntimeState>>>,
}

impl RoomOrchestrator {
    fn new() -> Self {
        Self {
            states: RwLock::new(HashMap::new()),
        }
    }

    fn state_for(&self, room_id: &str) -> Arc<RoomRuntimeState> {
        if let Ok(g) = self.states.read() {
            if let Some(s) = g.get(room_id) {
                return Arc::clone(s);
            }
        }
        let mut g = self.states.write().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            g.entry(room_id.to_string())
                .or_insert_with(|| Arc::new(RoomRuntimeState::new())),
        )
    }
}

pub fn global_orchestrator() -> &'static RoomOrchestrator {
    static INSTANCE: OnceLock<RoomOrchestrator> = OnceLock::new();
    INSTANCE.get_or_init(RoomOrchestrator::new)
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

fn emit_room_event(app: &AppHandle, payload: serde_json::Value) {
    let _ = app.emit("room_event", payload);
}

/// 懒启动或复用群成员运行时（支持原历史恢复与 F10 缺失优雅降级重建）。
/// 返回 `(SessionSlot, is_fresh_session, is_f10_rebuilt)`。
async fn ensure_member_runtime(
    app: &AppHandle,
    pool: &Arc<RuntimePool>,
    room_id: &str,
    cwd: &str,
    member: &RoomMember,
    initial_readonly: bool,
) -> Result<(Arc<SessionSlot>, bool, bool), String> {
    if let Some(existing) = pool.get_slot(&member.worker_session_id) {
        return Ok((existing, false, false));
    }

    let cfg = load_agents_config();
    let sid = member.worker_session_id.clone();
    let runtime_id = format!("rt_{sid}");
    let instance_token = generate_instance_token();
    let bridge_url = pool.bridge_base_url();
    let initial_access = if initial_readonly {
        AccessMode::ReadOnly
    } else {
        AccessMode::ReadWrite
    };
    let role = SessionRole::RoomMember {
        room_id: room_id.to_string(),
        member_id: member.member_id.clone(),
    };

    pool.register_token(
        instance_token.clone(),
        TokenBinding {
            runtime_id: runtime_id.clone(),
            session_id: sid.clone(),
            agent_kind: member.agent_kind,
            cwd: cwd.to_string(),
            role: role.clone(),
            access_mode: initial_access,
            confine_to_cwd: initial_readonly,
            bridge_enabled: false, // 群成员默认不注入场景 2b 自主桥接工具
        },
    );

    let spawn_once = |resume_path: Option<String>, resume_id: Option<String>| {
        let sink = pool.event_hub.sink(sid.clone());
        let cwd = cwd.to_string();
        let provider = member.provider.clone();
        let model = member.model.clone();
        let thinking = member.thinking_level.clone();
        let pmode = member.permission_mode.clone();
        let cfg = cfg.clone();
        let tok = instance_token.clone();
        let b_url = bridge_url.clone();
        let kind = member.agent_kind;
        async move {
            let opts = SpawnOptions {
                access_mode: initial_access,
                ephemeral: false, // 群成员保留原生 CLI 历史供跨重启恢复
                confine_to_cwd: initial_readonly,
                bridge_url: b_url,
                instance_token: Some(tok),
                ..Default::default()
            };
            match kind {
                AgentKind::Pi => {
                    let mut pi = PiBackend::spawn(
                        sink,
                        cwd,
                        provider,
                        model,
                        cfg.pi_path.clone(),
                        opts,
                    )
                    .await?;
                    if let Some(ref p) = resume_path {
                        if pi.switch_session(p.clone()).await? {
                            let _ = pi.stop().await;
                            return Err("Pi 切换历史会话被取消".into());
                        }
                    }
                    if let Some(ref lv) = thinking {
                        if !lv.trim().is_empty() {
                            let _ = pi.set_thinking_level(lv.clone()).await;
                        }
                    }
                    let state = pi.get_state().await.ok();
                    let sp = state
                        .as_ref()
                        .and_then(|v| v.get("sessionFile"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or(resume_path);
                    Ok::<_, String>((AgentRuntime::Pi(pi), None, None, sp))
                }
                AgentKind::Claude => {
                    let mode = pmode.unwrap_or_else(|| cfg.claude_default_permission_mode.clone());
                    let mut claude = ClaudeBackend::spawn(
                        sink,
                        cwd,
                        model,
                        Some(mode),
                        resume_id.clone(),
                        resume_path.clone(),
                        cfg.claude_path.clone(),
                        opts,
                    )
                    .await?;
                    if let Some(ref lv) = thinking {
                        if !lv.trim().is_empty() {
                            let _ = claude.set_thinking_level(lv.clone()).await;
                        }
                    }
                    let state = claude.get_state().await.ok();
                    let rid = state
                        .as_ref()
                        .and_then(|v| v.get("remoteSessionId"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or(resume_id);
                    let sp = state
                        .as_ref()
                        .and_then(|v| v.get("sessionFile"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or(resume_path);
                    Ok((AgentRuntime::Claude(claude), None, rid, sp))
                }
                AgentKind::Codex => {
                    let mode = pmode.unwrap_or_else(|| cfg.codex_default_permission_mode.clone());
                    let mut codex = CodexBackend::spawn(
                        sink,
                        cwd,
                        model,
                        Some(mode),
                        resume_path.clone(),
                        cfg.codex_path.clone(),
                        opts,
                        None,
                    )
                    .await?;
                    if let Some(ref lv) = thinking {
                        if !lv.trim().is_empty() {
                            let _ = codex.set_thinking_level(lv.clone()).await;
                        }
                    }
                    let tid = codex.thread_id().to_string();
                    let sp = codex.session_path().await.or(resume_path);
                    Ok((AgentRuntime::Codex(codex), Some(tid.clone()), Some(tid), sp))
                }
                AgentKind::Agy => {
                    let mut acp = AcpBackend::spawn(
                        sink,
                        cwd,
                        AcpLaunchSpec::agy(cfg.agy_path.clone()),
                        resume_id.or(resume_path),
                        opts,
                    )
                    .await?;
                    if let Some(ref m) = model {
                        if !m.trim().is_empty() {
                            let _ = acp.set_model(String::new(), m.clone()).await;
                        }
                    }
                    if let Some(ref lv) = thinking {
                        if !lv.trim().is_empty() {
                            let _ = acp.set_thinking_level(lv.clone()).await;
                        }
                    }
                    if initial_readonly {
                        let _ = acp.set_permission_mode("plan".to_string()).await;
                    } else {
                        let target = pmode
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| cfg.agy_default_permission_mode.clone());
                        if acp.current_permission_mode().await.as_deref() != Some(target.as_str()) {
                            let _ = acp.set_permission_mode(target).await;
                        }
                    }
                    let rid = Some(acp.acp_session_id().to_string());
                    let sp = acp.session_path();
                    Ok((AgentRuntime::Acp(acp), None, rid, sp))
                }
            }
        }
    };

    let had_prior =
        member.native_session_path.is_some() || member.native_remote_session_id.is_some();
    let mut f10_rebuilt = false;
    let spawn_result = if had_prior {
        match spawn_once(
            member.native_session_path.clone(),
            member.native_remote_session_id.clone(),
        )
        .await
        {
            Ok(v) => Ok(v),
            Err(first_err) => {
                // F10 优雅重建：原 CLI 会话文件被外部删除/损坏时，降级新建底层会话并回退注入最近 K 条房间摘要
                eprintln!(
                    "[rooms] 成员 {} 恢复原历史失败 ({first_err})，自动执行 F10 优雅重建",
                    member.alias
                );
                f10_rebuilt = true;
                spawn_once(None, None).await
            }
        }
    } else {
        spawn_once(None, None).await
    };

    let (runtime, codex_tid, remote_id, session_path) = match spawn_result {
        Ok(v) => v,
        Err(e) => {
            pool.remove_token(&instance_token);
            return Err(e);
        }
    };

    // 登记到编排会话登记表，过滤侧栏单聊污染并阻止 take_conflicting_codex 误杀
    global_registry().register(
        sid.clone(),
        member.agent_kind,
        remote_id.clone(),
        session_path.clone(),
        OrchestratedKind::RoomMember,
        room_id.to_string(),
    );

    // 若新产生了底层会话路径/ID，写回 meta.json 供下次重启恢复
    if remote_id != member.native_remote_session_id || session_path != member.native_session_path {
        if let Ok(mut meta) = store::load_room_meta(room_id) {
            if let Some(m) = meta.members.iter_mut().find(|m| m.member_id == member.member_id) {
                if session_path.is_some() {
                    m.native_session_path = session_path;
                }
                if remote_id.is_some() {
                    m.native_remote_session_id = remote_id;
                }
            }
            let _ = store::save_room_meta_locked(&meta).await;
            emit_room_event(
                app,
                json!({
                    "type": "room_meta_updated",
                    "roomId": room_id,
                    "meta": meta,
                }),
            );
        }
    }

    let slot = Arc::new(SessionSlot {
        session_id: sid,
        runtime_id,
        instance_token: Some(instance_token),
        agent_kind: member.agent_kind,
        cwd: cwd.to_string(),
        role,
        runtime: Arc::new(Mutex::new(runtime)),
        busy: AtomicBool::new(false),
        last_active: RwLock::new(Instant::now()),
        active_cancel: std::sync::Mutex::new(None),
        codex_thread_id: codex_tid,
    });
    let victims = pool.insert_slot_and_plan_eviction(Arc::clone(&slot));
    if !victims.is_empty() {
        stop_evicted_slots(app, victims).await;
    }

    Ok((slot, !had_prior || f10_rebuilt, f10_rebuilt))
}

async fn run_single_member_turn(
    app: AppHandle,
    pool: Arc<RuntimePool>,
    meta: RoomMeta,
    member: RoomMember,
    trigger_seq: u64,
    hop: u8,
    read_only: bool,
    cancel: CancellationToken,
) -> Option<(u64 /* agent_msg_seq */, String /* reply_text */)> {
    let started = Instant::now();
    let room_id = meta.room_id.clone();

    emit_room_event(
        &app,
        json!({
            "type": "member_turn_state",
            "roomId": room_id,
            "memberId": member.member_id,
            "alias": member.alias,
            "agentKind": member.agent_kind,
            "workerSessionId": member.worker_session_id,
            "state": "running",
            "readOnly": read_only,
            "replyToSeq": trigger_seq,
            "hop": hop,
        }),
    );

    // Stage 5：非并行单点可写轮次通过全局 WorkspaceWriteLease 仲裁，跨单聊/桥接/群聊强互斥
    let _write_guard = if !read_only {
        match global_write_leases().try_acquire(
            &meta.cwd,
            LeaseHolder::RoomSingleWrite {
                room_id: room_id.clone(),
                member_id: member.member_id.clone(),
                worker_session_id: member.worker_session_id.clone(),
                label: format!("群聊 · {}", member.alias),
            },
        ) {
            Ok(g) => Some(g),
            Err(conflict) => {
                let err_rec = TranscriptRecord::AgentMessage {
                    seq: 0,
                    ts: now_ms(),
                    member_id: member.member_id.clone(),
                    alias: member.alias.clone(),
                    agent_kind: member.agent_kind,
                    worker_session_id: member.worker_session_id.clone(),
                    reply_to_seq: trigger_seq,
                    hop,
                    read_only,
                    text: String::new(),
                    tool_summary: Vec::new(),
                    usage: None,
                    duration_ms: started.elapsed().as_millis() as u64,
                    status: "error".into(),
                    error: Some(conflict),
                };
                if let Ok(written) =
                    store::append_records_locked(&room_id, vec![err_rec], Some(now_ms())).await
                {
                    for r in written {
                        emit_room_event(
                            &app,
                            json!({ "type": "room_record_appended", "roomId": room_id, "record": r }),
                        );
                    }
                }
                emit_room_event(
                    &app,
                    json!({
                        "type": "member_turn_state",
                        "roomId": room_id,
                        "memberId": member.member_id,
                        "alias": member.alias,
                        "agentKind": member.agent_kind,
                        "workerSessionId": member.worker_session_id,
                        "state": "error",
                        "readOnly": read_only,
                        "replyToSeq": trigger_seq,
                        "hop": hop,
                    }),
                );
                return None;
            }
        }
    } else {
        None
    };

    let (slot, is_fresh, f10_rebuilt) =
        match ensure_member_runtime(&app, &pool, &room_id, &meta.cwd, &member, read_only).await {
            Ok(v) => v,
            Err(e) => {
                let err_rec = TranscriptRecord::AgentMessage {
                    seq: 0,
                    ts: now_ms(),
                    member_id: member.member_id.clone(),
                    alias: member.alias.clone(),
                    agent_kind: member.agent_kind,
                    worker_session_id: member.worker_session_id.clone(),
                    reply_to_seq: trigger_seq,
                    hop,
                    read_only,
                    text: String::new(),
                    tool_summary: Vec::new(),
                    usage: None,
                    duration_ms: started.elapsed().as_millis() as u64,
                    status: "error".into(),
                    error: Some(format!("启动成员失败: {e}")),
                };
                if let Ok(written) =
                    store::append_records_locked(&room_id, vec![err_rec], Some(now_ms())).await
                {
                    for r in written {
                        emit_room_event(
                            &app,
                            json!({ "type": "room_record_appended", "roomId": room_id, "record": r }),
                        );
                    }
                }
                emit_room_event(
                    &app,
                    json!({
                        "type": "member_turn_state",
                        "roomId": room_id,
                        "memberId": member.member_id,
                        "alias": member.alias,
                        "agentKind": member.agent_kind,
                        "workerSessionId": member.worker_session_id,
                        "state": "error",
                        "readOnly": read_only,
                        "replyToSeq": trigger_seq,
                        "hop": hop,
                    }),
                );
                return None;
            }
        };

    // 动态切换该轮只读/可写策略（Pi 经控制面策略端点，Claude/Codex/Agy 经 apply_turn_readonly）
    let access_mode = if read_only {
        AccessMode::ReadOnly
    } else {
        AccessMode::ReadWrite
    };
    pool.update_session_policy(
        &member.worker_session_id,
        Some(access_mode),
        Some(read_only),
        Some(false),
    );
    {
        let mut rt = slot.runtime.lock().await;
        if let Err(e) = rt
            .apply_turn_readonly(read_only, member.permission_mode.as_deref())
            .await
        {
            if read_only {
                emit_room_event(
                    &app,
                    json!({
                        "type": "member_turn_state",
                        "roomId": room_id,
                        "memberId": member.member_id,
                        "alias": member.alias,
                        "agentKind": member.agent_kind,
                        "workerSessionId": member.worker_session_id,
                        "state": "error",
                        "readOnly": read_only,
                        "replyToSeq": trigger_seq,
                        "hop": hop,
                    }),
                );
                let rec = TranscriptRecord::AgentMessage {
                    seq: 0,
                    ts: now_ms(),
                    member_id: member.member_id.clone(),
                    alias: member.alias.clone(),
                    agent_kind: member.agent_kind,
                    worker_session_id: member.worker_session_id.clone(),
                    reply_to_seq: trigger_seq,
                    hop,
                    read_only,
                    text: String::new(),
                    tool_summary: Vec::new(),
                    usage: None,
                    duration_ms: started.elapsed().as_millis() as u64,
                    status: "error".into(),
                    error: Some(format!("切换并行只读保护失败，已中止该轮以保障安全: {e}")),
                };
                if let Ok(written) =
                    store::append_records_locked(&room_id, vec![rec], Some(now_ms())).await
                {
                    for r in written {
                        emit_room_event(
                            &app,
                            json!({ "type": "room_record_appended", "roomId": room_id, "record": r }),
                        );
                    }
                }
                return None;
            }
        }
    }

    // 构造增量上下文（纯函数推导游标）
    let records = store::read_transcript(&room_id).unwrap_or_default();
    let cursors = store::derive_member_cursors(&records);
    let last_seen = cursors.get(&member.member_id).copied().unwrap_or(0);
    let prompt = build_delta_prompt(
        &meta,
        &member,
        &records,
        last_seen,
        trigger_seq,
        is_fresh,
        read_only,
        if f10_rebuilt { Some(10) } else { None },
    );

    slot.set_busy(true);
    // 铁律：先订阅后发 prompt
    let mut sub = pool.event_hub.subscribe(member.worker_session_id.clone());
    let send_res = {
        let mut rt = slot.runtime.lock().await;
        rt.send_prompt(prompt, None).await
    };
    if let Err(e) = send_res {
        drop(sub);
        slot.set_busy(false);
        if let Some(removed) = pool.remove_slot(&member.worker_session_id) {
            let mut rt = removed.runtime.lock().await;
            let _ = rt.stop().await;
        }
        let rec = TranscriptRecord::AgentMessage {
            seq: 0,
            ts: now_ms(),
            member_id: member.member_id.clone(),
            alias: member.alias.clone(),
            agent_kind: member.agent_kind,
            worker_session_id: member.worker_session_id.clone(),
            reply_to_seq: trigger_seq,
            hop,
            read_only,
            text: String::new(),
            tool_summary: Vec::new(),
            usage: None,
            duration_ms: started.elapsed().as_millis() as u64,
            status: "error".into(),
            error: Some(format!("发送消息失败: {e}")),
        };
        if let Ok(written) =
            store::append_records_locked(&room_id, vec![rec], Some(now_ms())).await
        {
            for r in written {
                emit_room_event(
                    &app,
                    json!({ "type": "room_record_appended", "roomId": room_id, "record": r }),
                );
            }
        }
        emit_room_event(
            &app,
            json!({
                "type": "member_turn_state",
                "roomId": room_id,
                "memberId": member.member_id,
                "alias": member.alias,
                "agentKind": member.agent_kind,
                "workerSessionId": member.worker_session_id,
                "state": "error",
                "readOnly": read_only,
                "replyToSeq": trigger_seq,
                "hop": hop,
            }),
        );
        return None;
    }

    let mut tool_counts: HashMap<String, u32> = HashMap::new();
    let mut usage: Option<MessageUsage> = None;
    let mut last_error: Option<String> = None;
    let mut status = "ok".to_string();
    let mut needs_destroy = false;

    let mut pending_rx = global_delegated_hub().subscribe_pending_count(&member.worker_session_id);
    let mut clock = PausableClock::new(Duration::from_secs(ROOM_MEMBER_TIMEOUT_SECS));

    loop {
        let paused = *pending_rx.borrow_and_update() > 0;
        clock.set_paused(paused);
        let sleep_left = clock.time_left();
        if let Some(left) = sleep_left {
            if left.is_zero() {
                status = "timeout".into();
                last_error = Some("成员响应超时".into());
                auto_deny_pending_delegated(
                    &app,
                    &slot,
                    &member.worker_session_id,
                    "群聊轮次超时自动取消",
                )
                .await;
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
            _ = cancel.cancelled() => {
                status = "cancelled".into();
                last_error = Some("已停止".into());
                auto_deny_pending_delegated(
                    &app,
                    &slot,
                    &member.worker_session_id,
                    "群聊已停止",
                )
                .await;
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
            _ = timeout_fut => {
                status = "timeout".into();
                last_error = Some("成员响应超时".into());
                auto_deny_pending_delegated(
                    &app,
                    &slot,
                    &member.worker_session_id,
                    "群聊轮次超时自动取消",
                )
                .await;
                needs_destroy = abort_and_wait_settle(&slot, &mut sub).await;
                break;
            }
            _ = pending_rx.changed(), if paused => {
                // 用户响应群聊内嵌审批后，下一轮循环恢复净超时计时
            }
            ev_opt = sub.critical_rx.recv() => {
                let Some(ev) = ev_opt else {
                    status = "error".into();
                    last_error = Some("事件通道关闭".into());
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
                    UnifiedEvent::PermissionRequest { mut request } => {
                        if read_only {
                            // 并行只读第二道防线：宿主自动拒批任何写/命令审批
                            let mut rt = slot.runtime.lock().await;
                            let _ = rt
                                .respond_permission(
                                    request.id,
                                    false,
                                    Some("群聊并行只读轮次自动拒绝写/执行权限请求".into()),
                                    None,
                                )
                                .await;
                        } else {
                            // 单点可写轮次：就地内嵌在对应成员气泡中等待人工审批，同时暂停超时计时
                            request.origin = Some(DelegatedOrigin {
                                owner_session_id: None,
                                target_session_id: member.worker_session_id.clone(),
                                call_id: None,
                                room_id: Some(room_id.clone()),
                                member_id: Some(member.member_id.clone()),
                                route_label: format!("群聊 · {}", member.alias),
                            });
                            global_delegated_hub().register(
                                &member.worker_session_id,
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
                        if read_only {
                            let mut rt = slot.runtime.lock().await;
                            let _ = rt
                                .respond_user_prompt(
                                    request.id,
                                    UserPromptResponse::Cancel {
                                        reason: Some("群聊并行只读轮次自动跳过交互提问".into()),
                                    },
                                )
                                .await;
                        } else {
                            request.origin = Some(DelegatedOrigin {
                                owner_session_id: None,
                                target_session_id: member.worker_session_id.clone(),
                                call_id: None,
                                room_id: Some(room_id.clone()),
                                member_id: Some(member.member_id.clone()),
                                route_label: format!("群聊 · {}", member.alias),
                            });
                            global_delegated_hub().register(
                                &member.worker_session_id,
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

    clear_pending_delegated_ui(&app, &member.worker_session_id);
    global_delegated_hub().cleanup_session(&member.worker_session_id);

    let (raw_text, _) = sub.snapshot_text();
    drop(sub);
    slot.set_busy(false);
    if needs_destroy {
        if let Some(removed) = pool.remove_slot(&member.worker_session_id) {
            let mut rt = removed.runtime.lock().await;
            let _ = rt.stop().await;
        }
    }

    let (reply, _) = truncate_reply(raw_text.trim(), DEFAULT_REPLY_CHAR_LIMIT, &member.worker_session_id);
    let mut tool_summary: Vec<ToolCountSummary> = tool_counts
        .into_iter()
        .map(|(name, count)| ToolCountSummary { name, count })
        .collect();
    tool_summary.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));

    let ts = now_ms();
    let mut batch = Vec::new();
    // 只有成功收到响应时推进该成员的 MemberDelivery 游标到 trigger_seq（绝不推进到 reply_seq！）
    if status == "ok" {
        batch.push(TranscriptRecord::MemberDelivery {
            seq: 0,
            ts,
            member_id: member.member_id.clone(),
            up_to_seq: trigger_seq,
            trigger_seq,
        });
    }
    batch.push(TranscriptRecord::AgentMessage {
        seq: 0,
        ts,
        member_id: member.member_id.clone(),
        alias: member.alias.clone(),
        agent_kind: member.agent_kind,
        worker_session_id: member.worker_session_id.clone(),
        reply_to_seq: trigger_seq,
        hop,
        read_only,
        text: reply.clone(),
        tool_summary,
        usage,
        duration_ms: started.elapsed().as_millis() as u64,
        status: status.clone(),
        error: last_error,
    });

    let mut msg_seq = None;
    if let Ok(written) = store::append_records_locked(&room_id, batch, Some(ts)).await {
        for r in written {
            if let TranscriptRecord::AgentMessage { seq, .. } = &r {
                msg_seq = Some(*seq);
            }
            emit_room_event(
                &app,
                json!({
                    "type": "room_record_appended",
                    "roomId": room_id,
                    "record": r,
                }),
            );
        }
    }

    let final_state = match status.as_str() {
        "ok" => "done",
        "cancelled" => "cancelled",
        _ => "error",
    };
    emit_room_event(
        &app,
        json!({
            "type": "member_turn_state",
            "roomId": room_id,
            "memberId": member.member_id,
            "alias": member.alias,
            "agentKind": member.agent_kind,
            "workerSessionId": member.worker_session_id,
            "state": final_state,
            "readOnly": read_only,
            "replyToSeq": trigger_seq,
            "hop": hop,
        }),
    );

    if status == "ok" {
        msg_seq.map(|s| (s, reply))
    } else {
        None
    }
}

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

/// 异步派发一轮（或多个接力跳）群聊执行。
fn spawn_round(
    app: AppHandle,
    pool: Arc<RuntimePool>,
    room_id: String,
    target_ids: Vec<String>,
    trigger_seq: u64,
    hop: u8,
    generation: u64,
) {
    tauri::async_runtime::spawn(async move {
        let state = global_orchestrator().state_for(&room_id);
        let mut cur_targets = target_ids;
        let mut cur_trigger = trigger_seq;
        let mut cur_hop = hop;

        loop {
            if state.current_gen() != generation {
                break;
            }
            let Ok(meta) = store::load_room_meta(&room_id) else {
                break;
            };
            let members_to_run: Vec<RoomMember> = cur_targets
                .iter()
                .filter_map(|id| {
                    meta.members
                        .iter()
                        .find(|m| &m.member_id == id && !m.muted)
                        .cloned()
                })
                .collect();
            if members_to_run.is_empty() {
                break;
            }

            let is_parallel = members_to_run.len() > 1;
            let mut futs = Vec::with_capacity(members_to_run.len());
            for m in members_to_run {
                let tok = CancellationToken::new();
                state.register_cancel(tok.clone());
                futs.push(run_single_member_turn(
                    app.clone(),
                    Arc::clone(&pool),
                    meta.clone(),
                    m,
                    cur_trigger,
                    cur_hop,
                    is_parallel,
                    tok,
                ));
            }

            let outcomes = join_all(futs).await;
            if state.current_gen() != generation {
                break;
            }

            // 检测成员回复中的 @队友 接力意向
            let max_hops = meta.routing.max_hops.clamp(1, 5);
            if cur_hop >= max_hops {
                break;
            }

            let mut relay_found: Option<(String, String, Vec<String>, Vec<String>, u64, String)> =
                None;
            for (idx, res) in outcomes.into_iter().enumerate() {
                let Some((reply_seq, reply_text)) = res else {
                    continue;
                };
                let from_id = cur_targets.get(idx).cloned().unwrap_or_default();
                let from_alias = meta
                    .members
                    .iter()
                    .find(|m| m.member_id == from_id)
                    .map(|m| m.alias.clone())
                    .unwrap_or_else(|| from_id.clone());
                let (is_all, mentioned_ids) = parse_mentions(&reply_text, &meta.members);
                let next_ids: Vec<String> = if is_all {
                    meta.members
                        .iter()
                        .filter(|m| !m.muted && m.member_id != from_id)
                        .map(|m| m.member_id.clone())
                        .collect()
                } else {
                    mentioned_ids
                        .into_iter()
                        .filter(|id| {
                            id != &from_id
                                && meta
                                    .members
                                    .iter()
                                    .any(|m| &m.member_id == id && !m.muted)
                        })
                        .collect()
                };
                if !next_ids.is_empty() {
                    let next_aliases: Vec<String> = next_ids
                        .iter()
                        .filter_map(|id| {
                            meta.members
                                .iter()
                                .find(|m| &m.member_id == id)
                                .map(|m| m.alias.clone())
                        })
                        .collect();
                    let preview: String = reply_text.chars().take(120).collect();
                    relay_found = Some((
                        from_id,
                        from_alias,
                        next_ids,
                        next_aliases,
                        reply_seq,
                        preview,
                    ));
                    break;
                }
            }

            let Some((from_id, from_alias, next_ids, next_aliases, reply_seq, preview)) =
                relay_found
            else {
                break;
            };

            if meta.routing.auto_relay {
                cur_targets = next_ids;
                cur_trigger = reply_seq;
                cur_hop += 1;
                continue;
            } else {
                // 默认建议式接力：推送卡片/芯片由用户一键确认，不失控互聊
                emit_room_event(
                    &app,
                    json!({
                        "type": "relay_suggested",
                        "roomId": room_id,
                        "fromMemberId": from_id,
                        "fromAlias": from_alias,
                        "targetMemberIds": next_ids,
                        "targetAliases": next_aliases,
                        "triggerSeq": reply_seq,
                        "hop": cur_hop + 1,
                        "promptPreview": preview,
                    }),
                );
                break;
            }
        }
    });
}

// --- Tauri Commands ---

#[tauri::command]
pub async fn create_room(
    title: String,
    cwd: String,
    members: Vec<CreateRoomMemberInput>,
    routing: Option<RoomRoutingConfig>,
) -> Result<RoomMeta, String> {
    if cwd.trim().is_empty() {
        return Err("请选择群聊工作目录".into());
    }
    if members.len() < 2 {
        return Err("群聊至少需要 2 名成员".into());
    }
    let ts = now_ms();
    let room_id = format!("room_{}_{}", ts, &generate_instance_token()[..6]);
    let room_title = if title.trim().is_empty() {
        let proj = std::path::Path::new(&cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("项目");
        format!("{proj} 多 Agent 群聊")
    } else {
        title.trim().to_string()
    };

    let mut built_members = Vec::with_capacity(members.len());
    for (idx, m) in members.into_iter().enumerate() {
        let member_id = format!("m_{}_{}", idx + 1, &generate_instance_token()[..4]);
        let alias = if m.alias.trim().is_empty() {
            format!("{}-{}", m.agent_kind.label(), idx + 1)
        } else {
            m.alias.trim().to_string()
        };
        let worker_session_id = format!("roomsess_{room_id}_{member_id}");
        built_members.push(RoomMember {
            member_id,
            agent_kind: m.agent_kind,
            alias,
            provider: m.provider.filter(|s| !s.trim().is_empty()),
            model: m.model.filter(|s| !s.trim().is_empty()),
            thinking_level: m.thinking_level.filter(|s| !s.trim().is_empty()),
            permission_mode: m.permission_mode.filter(|s| !s.trim().is_empty()),
            persona: m.persona.trim().to_string(),
            muted: false,
            native_session_path: None,
            native_remote_session_id: None,
            worker_session_id,
        });
    }

    let mut r_cfg = routing.unwrap_or_default().normalize();
    if r_cfg.moderator_member_id.is_none() {
        r_cfg.moderator_member_id = built_members.first().map(|m| m.member_id.clone());
    }

    let meta = RoomMeta {
        version: 1,
        room_id,
        title: room_title,
        cwd: cwd.trim().to_string(),
        created_at: ts,
        updated_at: ts,
        routing: r_cfg,
        members: built_members,
    };
    store::save_room_meta_locked(&meta).await?;
    Ok(meta)
}

#[tauri::command]
pub fn list_rooms() -> Result<Vec<RoomSummary>, String> {
    store::list_all_rooms()
}

#[tauri::command]
pub fn get_room_detail(room_id: String) -> Result<serde_json::Value, String> {
    let meta = store::load_room_meta(&room_id)?;
    let records = store::read_transcript(&room_id)?;
    Ok(json!({
        "meta": meta,
        "records": records,
    }))
}

#[tauri::command]
pub async fn update_room_meta(
    app: AppHandle,
    state: tauri::State<'_, crate::SharedRuntime>,
    room_id: String,
    title: Option<String>,
    routing: Option<RoomRoutingConfig>,
    members: Option<Vec<RoomMember>>,
) -> Result<RoomMeta, String> {
    let mut meta = store::load_room_meta(&room_id)?;
    let prev_members = meta.members.clone();
    if let Some(t) = title {
        if !t.trim().is_empty() {
            meta.title = t.trim().to_string();
        }
    }
    if let Some(r) = routing {
        meta.routing = r.normalize();
    }
    if let Some(ms) = members {
        if !ms.is_empty() {
            meta.members = ms;
        }
    }
    meta.updated_at = now_ms();
    store::save_room_meta_locked(&meta).await?;
    emit_room_event(
        &app,
        json!({
            "type": "room_meta_updated",
            "roomId": room_id,
            "meta": meta,
        }),
    );

    // 异步热同步已运行成员的模型 / 思考深度 / 权限模式，并回收已移出或切后端的成员槽位（严禁跨 .await 持池锁）
    let pool = Arc::clone(state.inner());
    let next_members = meta.members.clone();
    tauri::async_runtime::spawn(async move {
        // 1. 停止已移出或切换了 agent_kind 的成员进程
        for old in &prev_members {
            let cur = next_members.iter().find(|m| m.member_id == old.member_id);
            let removed_or_switched = match cur {
                None => true,
                Some(m) => m.agent_kind != old.agent_kind,
            };
            if removed_or_switched {
                if let Some(slot) = pool.remove_slot(&old.worker_session_id) {
                    let mut rt = slot.runtime.lock().await;
                    let _ = rt.stop().await;
                }
            }
        }

        // 2. 对仍在池中运行的成员热生效 model / thinking_level / permission_mode 变更
        for cur in &next_members {
            let Some(old) = prev_members.iter().find(|m| m.member_id == cur.member_id) else {
                continue;
            };
            if old.agent_kind != cur.agent_kind {
                continue;
            }
            let model_changed = old.provider != cur.provider || old.model != cur.model;
            let thinking_changed = old.thinking_level != cur.thinking_level;
            let perm_changed = old.permission_mode != cur.permission_mode;
            if !model_changed && !thinking_changed && !perm_changed {
                continue;
            }
            let Some(slot) = pool.get_slot(&cur.worker_session_id) else {
                continue;
            };
            let mut rt = slot.runtime.lock().await;
            if model_changed {
                if let Some(ref model_id) = cur.model {
                    if !model_id.trim().is_empty() {
                        let prov = cur.provider.clone().unwrap_or_default();
                        if let Err(e) = rt.set_model(prov, model_id.clone()).await {
                            eprintln!("[rooms] 成员 {} 热切模型失败: {e}", cur.alias);
                        }
                    }
                }
            }
            if thinking_changed {
                if let Some(ref lv) = cur.thinking_level {
                    if !lv.trim().is_empty() {
                        if let Err(e) = rt.set_thinking_level(lv.clone()).await {
                            eprintln!("[rooms] 成员 {} 热切思考深度失败: {e}", cur.alias);
                        }
                    }
                }
            }
            if perm_changed {
                if let Some(ref pm) = cur.permission_mode {
                    if !pm.trim().is_empty() {
                        if let Err(e) = rt.set_permission_mode(pm.clone()).await {
                            eprintln!("[rooms] 成员 {} 热切权限模式失败: {e}", cur.alias);
                        }
                    }
                }
            }
        }
    });

    Ok(meta)
}

#[tauri::command]
pub async fn delete_room(
    state: tauri::State<'_, crate::SharedRuntime>,
    room_id: String,
) -> Result<(), String> {
    let rstate = global_orchestrator().state_for(&room_id);
    let _ = rstate.bump_and_cancel_all();
    if let Ok(meta) = store::load_room_meta(&room_id) {
        for m in meta.members {
            if let Some(slot) = state.remove_slot(&m.worker_session_id) {
                let mut rt = slot.runtime.lock().await;
                let _ = rt.stop().await;
            }
        }
    }
    store::delete_room_dir(&room_id).await
}

#[tauri::command]
pub async fn send_room_message(
    app: AppHandle,
    state: tauri::State<'_, crate::SharedRuntime>,
    room_id: String,
    text: String,
    mentions: Option<Vec<String>>,
) -> Result<u64, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("群聊消息不能为空".into());
    }
    let mut meta = store::load_room_meta(&room_id)?;
    let rstate = global_orchestrator().state_for(&room_id);
    let (generation, _) = rstate.bump_and_cancel_all();

    let structured = mentions.unwrap_or_default();
    let (parsed_all, parsed_ids) = parse_mentions(trimmed, &meta.members);
    let want_all = structured.iter().any(|x| x == "all") || parsed_all;

    let mut targets: Vec<String> = Vec::new();
    if want_all {
        targets = meta
            .members
            .iter()
            .filter(|m| !m.muted)
            .map(|m| m.member_id.clone())
            .collect();
    } else {
        for id in structured.into_iter().chain(parsed_ids.into_iter()) {
            if meta.members.iter().any(|m| m.member_id == id && !m.muted) && !targets.contains(&id)
            {
                targets.push(id);
            }
        }
    }

    // 无显式 @ 时按房间默认路由策略决策
    if targets.is_empty() {
        match meta.routing.default_mode {
            RoomRoutingMode::AllParallel => {
                targets = meta
                    .members
                    .iter()
                    .filter(|m| !m.muted)
                    .map(|m| m.member_id.clone())
                    .collect();
            }
            RoomRoutingMode::LastOrModerator => {
                let fallback = meta
                    .routing
                    .last_target_member_id
                    .as_deref()
                    .and_then(|id| meta.members.iter().find(|m| m.member_id == id && !m.muted))
                    .or_else(|| {
                        meta.routing
                            .moderator_member_id
                            .as_deref()
                            .and_then(|id| meta.members.iter().find(|m| m.member_id == id && !m.muted))
                    })
                    .or_else(|| meta.members.iter().find(|m| !m.muted));
                if let Some(m) = fallback {
                    targets.push(m.member_id.clone());
                }
            }
        }
    }

    if targets.is_empty() {
        return Err("房间内没有可响应的非静音成员".into());
    }

    if targets.len() == 1 {
        meta.routing.last_target_member_id = Some(targets[0].clone());
        meta.updated_at = now_ms();
        let _ = store::save_room_meta_locked(&meta).await;
        emit_room_event(
            &app,
            json!({
                "type": "room_meta_updated",
                "roomId": room_id,
                "meta": meta,
            }),
        );
    }

    let ts = now_ms();
    let rec = TranscriptRecord::UserMessage {
        seq: 0,
        ts,
        text: trimmed.to_string(),
        mentions: if want_all {
            vec!["all".into()]
        } else {
            targets.clone()
        },
    };
    let written = store::append_records_locked(&room_id, vec![rec], Some(ts)).await?;
    let user_seq = written[0].seq();
    emit_room_event(
        &app,
        json!({
            "type": "room_record_appended",
            "roomId": room_id,
            "record": written[0],
        }),
    );

    spawn_round(
        app,
        Arc::clone(state.inner()),
        room_id,
        targets,
        user_seq,
        0,
        generation,
    );
    Ok(user_seq)
}

#[tauri::command]
pub async fn confirm_room_relay(
    app: AppHandle,
    state: tauri::State<'_, crate::SharedRuntime>,
    room_id: String,
    target_member_ids: Vec<String>,
    trigger_seq: u64,
    hop: u8,
) -> Result<(), String> {
    if target_member_ids.is_empty() {
        return Ok(());
    }
    let rstate = global_orchestrator().state_for(&room_id);
    let generation = rstate.current_gen();
    spawn_round(
        app,
        Arc::clone(state.inner()),
        room_id,
        target_member_ids,
        trigger_seq,
        hop,
        generation,
    );
    Ok(())
}

#[tauri::command]
pub fn stop_room_all(room_id: String) -> usize {
    let rstate = global_orchestrator().state_for(&room_id);
    let (_, count) = rstate.bump_and_cancel_all();
    count
}
