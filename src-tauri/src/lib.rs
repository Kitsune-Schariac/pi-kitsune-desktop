mod agents_config;
mod attach;
mod backends;
mod behavior_stats;
mod bridge;
mod capture;
mod git;
mod local_path;
mod models_config;
mod provider_probe;
mod rooms;
mod runtime;
mod search;
mod session_fs;
mod settings_config;
mod subagent_fleet;
mod token_stats;

use backends::acp::{AcpBackend, AcpLaunchSpec};
use backends::claude::ClaudeBackend;
use backends::codex::CodexBackend;
use backends::pi::PiBackend;
use backends::{AccessMode, AgentKind, AgentRuntime, SpawnOptions, UserPromptResponse};
use runtime::event_hub::AgentEventHub;
use runtime::invoker::{invoke_agent, InvokeRequest};
use runtime::pool::{
    generate_instance_token, stop_evicted_slots, RuntimeBudget, RuntimePool, SessionRole,
    SessionSlot, TokenBinding, IDLE_WORKER_TTL,
};
use runtime::registry::{global_registry, OrchestratedKind};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager, State};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// 全局共享进程池：外层 `Arc<RuntimePool>` 内部采用两级细粒度锁（索引瞬时锁 + 每会话独立异步锁），
/// 彻底消除跨会话 `.await` 阻塞。
pub type SharedRuntime = Arc<RuntimePool>;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 应用版本号 (编译期来自 Cargo.toml): 标题栏展示用。
#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// 查询当前全局运行时进程预算（供顶部/检查器轻量展示）。
#[tauri::command]
fn list_runtime_budget(state: State<'_, SharedRuntime>) -> RuntimeBudget {
    state.budget_snapshot()
}

/// 一键回收全部空闲桥接 Worker 进程，释放内存。
#[tauri::command]
async fn reclaim_idle_workers(state: State<'_, SharedRuntime>) -> Result<u32, String> {
    let victims = state.take_idle_workers(Duration::ZERO);
    let count = victims.len() as u32;
    for slot in victims {
        let mut rt = slot.runtime.lock().await;
        let _ = rt.stop().await;
    }
    Ok(count)
}

// --- 模型配置保存后的预热槽废弃 ---

/// 废弃 PI warm 预热槽: pi 只在启动时读 models.json / settings.json, 已就绪的预热槽里是旧配置的进程,
/// 直接弃掉让下一个新建会话重新 spawn。已运行会话不受影响 (UI 侧提示重启)
#[tauri::command]
async fn discard_warm_runtime(state: State<'_, SharedRuntime>) -> Result<(), String> {
    let mut warm = state.pi_warm.lock().await;
    warm.drop_warm();
    Ok(())
}

/// 启动一个 Agent 会话, 返回 `{ sessionId, agentKind, capabilities, entries }` (多个会话并存)。
/// 慢操作 (spawn/switch) 与各会话命令均不持有全局池锁, 避免并发互相阻塞。
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn start_session(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    cwd: String,
    agent_kind: Option<AgentKind>,
    provider: Option<String>,
    model: Option<String>,
    permission_mode: Option<String>,
    session_path: Option<String>,
    session_id: Option<String>,
    bridge_enabled: Option<bool>,
) -> Result<serde_json::Value, String> {
    let kind = agent_kind.unwrap_or(AgentKind::Pi);
    let session_id = session_id.unwrap_or_else(|| format!("sess_{}", now_ms()));
    let runtime_id = format!("rt_{session_id}");
    let cfg = agents_config::load_agents_config();
    let bridge_cfg = bridge::config::load_bridge_config();
    let want_bridge = bridge_enabled.unwrap_or(bridge_cfg.enabled);
    let pool = state.inner();

    match kind {
        AgentKind::Pi => {
            // 首帧直读: 历史会话 entries 由 Rust 直接解析 jsonl (零 pi 进程依赖, ~1ms, 锁外)
            let entries = match &session_path {
                Some(path) => {
                    let abs = crate::session_fs::ensure_within_sessions(std::path::Path::new(path))?;
                    crate::session_fs::read_session_entries(&abs)?
                }
                None => Vec::new(),
            };

            // 阶段 1 (PiWarmPool 独立锁, 快速): 取 warm / 丢弃不匹配 warm / 标记预热
            let (warm_rt, warm_epoch) = {
                let mut warm = pool.pi_warm.lock().await;
                let taken = match warm.take_warm(&cwd) {
                    Some(rt) => Some(rt),
                    None => {
                        warm.drop_warm();
                        None
                    }
                };
                let epoch = warm.mark_warming();
                (taken, epoch)
            };

            // 阶段 2 (无锁, 慢操作): spawn (或复用 warm) + switch_session
            let reused_warm = warm_rt.is_some();
            let pi_override = cfg.pi_path.clone();
            let bridge_url = pool.bridge_base_url();

            let (mut pi, instance_token) = match warm_rt {
                Some(rt) => {
                    let tok = rt.instance_token().map(str::to_string);
                    (rt, tok)
                }
                None => {
                    let tok = generate_instance_token();
                    pool.register_token(
                        tok.clone(),
                        TokenBinding {
                            runtime_id: runtime_id.clone(),
                            session_id: session_id.clone(),
                            agent_kind: AgentKind::Pi,
                            cwd: cwd.clone(),
                            role: SessionRole::UserPrimary,
                            access_mode: AccessMode::ReadWrite,
                            confine_to_cwd: false,
                            bridge_enabled: want_bridge,
                        },
                    );
                    let opts = SpawnOptions {
                        access_mode: AccessMode::ReadWrite,
                        ephemeral: false,
                        confine_to_cwd: false,
                        bridge_url: bridge_url.clone(),
                        instance_token: Some(tok.clone()),
                        ..Default::default()
                    };
                    let sink = pool.event_hub.sink(session_id.clone());
                    let rt = match PiBackend::spawn(
                        sink,
                        cwd.clone(),
                        provider,
                        model,
                        pi_override.clone(),
                        opts,
                    )
                    .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            pool.remove_token(&tok);
                            return Err(e);
                        }
                    };
                    (rt, Some(tok))
                }
            };

            if reused_warm {
                pi.rebind_session(session_id.clone()).await;
                if let Some(ref tok) = instance_token {
                    pool.update_token_binding(tok, |b| {
                        b.session_id = session_id.clone();
                        b.runtime_id = runtime_id.clone();
                        b.cwd = cwd.clone();
                        b.role = SessionRole::UserPrimary;
                        b.access_mode = AccessMode::ReadWrite;
                        b.confine_to_cwd = false;
                        b.bridge_enabled = want_bridge;
                    });
                }
            }

            if let Some(path) = session_path {
                match pi.switch_session(path).await {
                    Ok(true) => {
                        let _ = pi.stop().await;
                        if let Some(ref tok) = instance_token {
                            pool.remove_token(tok);
                        }
                        return Err("切换会话被扩展取消".into());
                    }
                    Ok(false) => {}
                    Err(e) => {
                        let _ = pi.stop().await;
                        if let Some(ref tok) = instance_token {
                            pool.remove_token(tok);
                        }
                        return Err(format!("加载会话失败: {e}"));
                    }
                }
            }

            let runtime = AgentRuntime::Pi(pi);
            let capabilities = runtime.capabilities();
            let slot = Arc::new(SessionSlot {
                session_id: session_id.clone(),
                runtime_id,
                instance_token,
                agent_kind: AgentKind::Pi,
                cwd: cwd.clone(),
                role: SessionRole::UserPrimary,
                runtime: Arc::new(Mutex::new(runtime)),
                busy: AtomicBool::new(false),
                last_active: std::sync::RwLock::new(Instant::now()),
                active_cancel: std::sync::Mutex::new(None),
                codex_thread_id: None,
            });
            let victims = pool.insert_slot_and_plan_eviction(slot);
            stop_evicted_slots(&app, victims).await;

            // 后台预热同 cwd 的下一个 PI 实例（同样带内置控制扩展与独立 Token，复用即秒切）
            if let Some(epoch) = warm_epoch {
                let pool2 = Arc::clone(pool);
                let cwd2 = cwd.clone();
                let warm_sid = format!("warm_{}", now_ms());
                let warm_tok = generate_instance_token();
                tauri::async_runtime::spawn(async move {
                    pool2.register_token(
                        warm_tok.clone(),
                        TokenBinding {
                            runtime_id: format!("rt_{warm_sid}"),
                            session_id: warm_sid.clone(),
                            agent_kind: AgentKind::Pi,
                            cwd: cwd2.clone(),
                            role: SessionRole::UserPrimary,
                            access_mode: AccessMode::ReadWrite,
                            confine_to_cwd: false,
                            bridge_enabled: want_bridge,
                        },
                    );
                    let opts = SpawnOptions {
                        access_mode: AccessMode::ReadWrite,
                        ephemeral: false,
                        confine_to_cwd: false,
                        bridge_url: pool2.bridge_base_url(),
                        instance_token: Some(warm_tok.clone()),
                        ..Default::default()
                    };
                    let sink = pool2.event_hub.sink(warm_sid);
                    let rt = PiBackend::spawn(sink, cwd2.clone(), None, None, pi_override, opts).await;
                    let ok = rt.is_ok();
                    let mut warm = pool2.pi_warm.lock().await;
                    warm.finish_warming(cwd2, epoch, rt);
                    if !ok {
                        pool2.remove_token(&warm_tok);
                    }
                });
            }

            let initial_plan = backends::plan::derive_active_plan_from_entries(&entries);
            Ok(serde_json::json!({
                "sessionId": session_id,
                "agentKind": kind,
                "capabilities": capabilities,
                "entries": entries,
                "plan": initial_plan,
                "bridgeEnabled": want_bridge,
            }))
        }
        AgentKind::Claude => {
            let (entries, resume_id) = match &session_path {
                Some(path) => {
                    let abs = backends::claude::history::ensure_within_claude_projects(
                        std::path::Path::new(path),
                    )?;
                    let entries = backends::claude::history::read_claude_session_entries(&abs)?;
                    let rid = backends::claude::history::extract_claude_session_id(&abs);
                    (entries, rid)
                }
                None => (Vec::new(), None),
            };
            let mode = permission_mode.unwrap_or_else(|| cfg.claude_default_permission_mode.clone());
            let sink = pool.event_hub.sink(session_id.clone());

            let mut spawn_opts = SpawnOptions::default();
            let mut instance_token: Option<String> = None;
            let mut active_bridge = false;
            if want_bridge {
                if let (Some(url), Ok(shim)) = (
                    pool.bridge_base_url(),
                    bridge::history::resolve_bridge_shim_path(),
                ) {
                    if let Ok(mcp_path) =
                        bridge::history::write_keyless_claude_mcp_config(&runtime_id, &shim)
                    {
                        let tok = generate_instance_token();
                        pool.register_token(
                            tok.clone(),
                            TokenBinding {
                                runtime_id: runtime_id.clone(),
                                session_id: session_id.clone(),
                                agent_kind: AgentKind::Claude,
                                cwd: cwd.clone(),
                                role: SessionRole::UserPrimary,
                                access_mode: AccessMode::ReadWrite,
                                confine_to_cwd: false,
                                bridge_enabled: true,
                            },
                        );
                        spawn_opts.bridge_url = Some(url);
                        spawn_opts.instance_token = Some(tok.clone());
                        spawn_opts.claude_mcp_config_path =
                            Some(mcp_path.to_string_lossy().to_string());
                        spawn_opts.claude_allowed_tools =
                            Some("mcp__kitsune_bridge__*".to_string());
                        if let Ok(hint_path) = bridge::history::ensure_bridge_hint_file(
                            bridge::tools::BRIDGE_INSTRUCTIONS,
                        ) {
                            spawn_opts.claude_append_system_prompt_file =
                                Some(hint_path.to_string_lossy().to_string());
                        }
                        instance_token = Some(tok);
                        active_bridge = true;
                    }
                }
            }

            let claude = match ClaudeBackend::spawn(
                sink,
                cwd.clone(),
                model,
                Some(mode.clone()),
                resume_id,
                session_path,
                cfg.claude_path.clone(),
                spawn_opts,
            )
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    if let Some(ref tok) = instance_token {
                        pool.remove_token(tok);
                    }
                    return Err(e);
                }
            };
            let runtime = AgentRuntime::Claude(claude);
            let capabilities = runtime.capabilities();
            let slot = Arc::new(SessionSlot {
                session_id: session_id.clone(),
                runtime_id,
                instance_token,
                agent_kind: AgentKind::Claude,
                cwd,
                role: SessionRole::UserPrimary,
                runtime: Arc::new(Mutex::new(runtime)),
                busy: AtomicBool::new(false),
                last_active: std::sync::RwLock::new(Instant::now()),
                active_cancel: std::sync::Mutex::new(None),
                codex_thread_id: None,
            });
            let victims = pool.insert_slot_and_plan_eviction(slot);
            stop_evicted_slots(&app, victims).await;

            let initial_plan = backends::plan::derive_active_plan_from_entries(&entries);
            Ok(serde_json::json!({
                "sessionId": session_id,
                "agentKind": kind,
                "capabilities": capabilities,
                "permissionMode": mode,
                "entries": entries,
                "plan": initial_plan,
                "bridgeEnabled": active_bridge,
            }))
        }
        AgentKind::Agy => {
            let sink = pool.event_hub.sink(session_id.clone());
            let mut spawn_opts = SpawnOptions::default();
            let mut instance_token: Option<String> = None;
            let mut active_bridge = false;
            if want_bridge {
                if let (Some(url), Ok(shim)) = (
                    pool.bridge_base_url(),
                    bridge::history::resolve_bridge_shim_path(),
                ) {
                    let tok = generate_instance_token();
                    pool.register_token(
                        tok.clone(),
                        TokenBinding {
                            runtime_id: runtime_id.clone(),
                            session_id: session_id.clone(),
                            agent_kind: AgentKind::Agy,
                            cwd: cwd.clone(),
                            role: SessionRole::UserPrimary,
                            access_mode: AccessMode::ReadWrite,
                            confine_to_cwd: false,
                            bridge_enabled: true,
                        },
                    );
                    spawn_opts.acp_mcp_servers = vec![serde_json::json!({
                        "name": "kitsune_bridge",
                        "command": shim.to_string_lossy(),
                        "args": [],
                        "env": [
                            { "name": "KITSUNE_BRIDGE_URL", "value": url },
                            { "name": "KITSUNE_INSTANCE_TOKEN", "value": tok }
                        ]
                    })];
                    spawn_opts.acp_auto_allow_bridge_mcp = true;
                    instance_token = Some(tok);
                    active_bridge = true;
                }
            }
            let mut acp = match AcpBackend::spawn(
                sink,
                cwd.clone(),
                AcpLaunchSpec::agy(cfg.agy_path.clone()),
                session_path,
                spawn_opts,
            )
            .await
            {
                Ok(a) => a,
                Err(e) => {
                    if let Some(ref tok) = instance_token {
                        pool.remove_token(tok);
                    }
                    return Err(e);
                }
            };
            let desired_mode = permission_mode
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| cfg.agy_default_permission_mode.clone());
            if acp.current_permission_mode().await.as_deref() != Some(desired_mode.as_str()) {
                if let Err(e) = acp.set_permission_mode(desired_mode.clone()).await {
                    eprintln!("[start_session] AGY 应用初始权限模式 {desired_mode} 失败: {e}");
                }
            }
            let entries = acp.take_initial_entries();
            let initial_plan = acp.take_initial_plan();
            let resolved_session_path = acp.session_path();
            let current_mode = acp.current_permission_mode().await;
            let live_modes = acp.available_permission_modes().await;
            let runtime = AgentRuntime::Acp(acp);
            let mut capabilities = runtime.capabilities();
            if !live_modes.is_empty() {
                capabilities.permission_modes = live_modes;
            }
            let slot = Arc::new(SessionSlot {
                session_id: session_id.clone(),
                runtime_id,
                instance_token,
                agent_kind: AgentKind::Agy,
                cwd,
                role: SessionRole::UserPrimary,
                runtime: Arc::new(Mutex::new(runtime)),
                busy: AtomicBool::new(false),
                last_active: std::sync::RwLock::new(Instant::now()),
                active_cancel: std::sync::Mutex::new(None),
                codex_thread_id: None,
            });
            let victims = pool.insert_slot_and_plan_eviction(slot);
            stop_evicted_slots(&app, victims).await;

            Ok(serde_json::json!({
                "sessionId": session_id,
                "agentKind": kind,
                "capabilities": capabilities,
                "permissionMode": current_mode,
                "sessionPath": resolved_session_path,
                "entries": entries,
                "plan": initial_plan,
                "bridgeEnabled": active_bridge,
            }))
        }
        AgentKind::Codex => {
            let resume_tid = session_path
                .as_deref()
                .and_then(backends::codex::history::extract_codex_thread_id);

            // 编排登记表拦截：若该 Codex 线程归属群聊成员，禁止从单聊入口抢占写锁
            if let Some(rec) = global_registry().matches_native_session(
                AgentKind::Codex,
                resume_tid.as_deref(),
                session_path.as_deref(),
            ) {
                if rec.role == OrchestratedKind::RoomMember {
                    return Err(format!(
                        "该 Codex 会话归属于群聊房间 ({})，请直接在对应群聊中对话，避免抢占写锁",
                        rec.owner_id
                    ));
                }
            }

            // 阶段 1 (锁内, 快速): 摘除池中占着同一 threadId 或同 sessionId 的旧 Codex runtime
            let conflicting = pool.take_conflicting_codex(&session_id, resume_tid.as_deref())?;
            // 阶段 1.5 (锁外): 先停止旧进程释放 `~/.codex/thread-writer-locks/` 写锁, 再拉起新进程
            for old_slot in conflicting {
                {
                    let mut old_rt = old_slot.runtime.lock().await;
                    let _ = old_rt.stop().await;
                }
                if old_slot.session_id != session_id {
                    let _ = app.emit(
                        "session_evicted",
                        serde_json::json!({ "sessionId": old_slot.session_id }),
                    );
                }
            }

            let mode =
                permission_mode.unwrap_or_else(|| cfg.codex_default_permission_mode.clone());
            let sink = pool.event_hub.sink(session_id.clone());

            let mut spawn_opts = SpawnOptions::default();
            let mut instance_token: Option<String> = None;
            let mut dyn_handler: Option<backends::codex::DynamicToolHandler> = None;
            let mut active_bridge = false;

            if want_bridge {
                if resume_tid.is_none() {
                    // Stage 1 D1/D2 实测：新线程优先走进程内 dynamicTools，零外部进程开销
                    spawn_opts.codex_dynamic_tools =
                        Some(bridge::tools::codex_dynamic_tool_definitions());
                    spawn_opts.codex_developer_instructions =
                        Some(bridge::tools::BRIDGE_INSTRUCTIONS.to_string());
                    let app_c = app.clone();
                    let pool_c = Arc::clone(pool);
                    let sid_c = session_id.clone();
                    let cwd_c = cwd.clone();
                    dyn_handler = Some(Arc::new(move |call_id, tool_name, arguments| {
                        let app_c = app_c.clone();
                        let pool_c = Arc::clone(&pool_c);
                        let sid_c = sid_c.clone();
                        let cwd_c = cwd_c.clone();
                        Box::pin(async move {
                            let caller = bridge::tools::CallerContext {
                                session_id: sid_c.clone(),
                                agent_kind: AgentKind::Codex,
                                cwd: cwd_c,
                                depth: 0,
                                session_chain: vec![sid_c],
                                bridge_enabled: true,
                            };
                            let (status, payload) = bridge::tools::dispatch_bridge_tool(
                                &app_c,
                                &pool_c,
                                caller,
                                Some(call_id),
                                &tool_name,
                                arguments,
                            )
                            .await;
                            let text = serde_json::to_string(&payload)
                                .unwrap_or_else(|_| "{}".to_string());
                            (status < 400, text)
                        })
                    }));
                    active_bridge = true;
                } else if let (Some(url), Ok(shim)) = (
                    pool.bridge_base_url(),
                    bridge::history::resolve_bridge_shim_path(),
                ) {
                    // Stage 1 D3 实测：恢复线程不含 dynamicTools，改由 -c 临时注入 stdio MCP shim（零改 config.toml）
                    let tok = generate_instance_token();
                    pool.register_token(
                        tok.clone(),
                        TokenBinding {
                            runtime_id: runtime_id.clone(),
                            session_id: session_id.clone(),
                            agent_kind: AgentKind::Codex,
                            cwd: cwd.clone(),
                            role: SessionRole::UserPrimary,
                            access_mode: AccessMode::ReadWrite,
                            confine_to_cwd: false,
                            bridge_enabled: true,
                        },
                    );
                    let shim_toml = serde_json::to_string(&shim.to_string_lossy().to_string())
                        .unwrap_or_else(|_| "\"kitsune-mcp-bridge\"".into());
                    spawn_opts.bridge_url = Some(url);
                    spawn_opts.instance_token = Some(tok.clone());
                    spawn_opts.codex_extra_config_args = vec![
                        "-c".into(),
                        format!("mcp_servers.kitsune_bridge.command={shim_toml}"),
                        "-c".into(),
                        "mcp_servers.kitsune_bridge.args=[]".into(),
                        "-c".into(),
                        "mcp_servers.kitsune_bridge.env_vars=[\"KITSUNE_BRIDGE_URL\",\"KITSUNE_INSTANCE_TOKEN\"]".into(),
                        "-c".into(),
                        "mcp_servers.kitsune_bridge.tool_timeout_sec=3600".into(),
                    ];
                    instance_token = Some(tok);
                    active_bridge = true;
                }
            }

            let mut codex = match CodexBackend::spawn(
                sink,
                cwd.clone(),
                model,
                Some(mode),
                session_path,
                cfg.codex_path.clone(),
                spawn_opts,
                dyn_handler,
            )
            .await
            {
                Ok(c) => c,
                Err(e) => {
                    if let Some(ref tok) = instance_token {
                        pool.remove_token(tok);
                    }
                    return Err(e);
                }
            };
            let tid = codex.thread_id().to_string();
            let entries = codex.take_initial_entries();
            let initial_plan = codex.take_initial_plan();
            let migration_notice = codex.take_migration_notice();
            let resolved_session_path = codex.session_path().await;
            let current_mode = codex.current_permission_mode().await;
            let runtime = AgentRuntime::Codex(codex);
            let capabilities = runtime.capabilities();
            let slot = Arc::new(SessionSlot {
                session_id: session_id.clone(),
                runtime_id,
                instance_token,
                agent_kind: AgentKind::Codex,
                cwd,
                role: SessionRole::UserPrimary,
                runtime: Arc::new(Mutex::new(runtime)),
                busy: AtomicBool::new(false),
                last_active: std::sync::RwLock::new(Instant::now()),
                active_cancel: std::sync::Mutex::new(None),
                codex_thread_id: Some(tid),
            });
            let victims = pool.insert_slot_and_plan_eviction(slot);
            stop_evicted_slots(&app, victims).await;

            Ok(serde_json::json!({
                "sessionId": session_id,
                "agentKind": kind,
                "capabilities": capabilities,
                "permissionMode": current_mode,
                "sessionPath": resolved_session_path,
                "entries": entries,
                "plan": initial_plan,
                "notice": migration_notice,
                "bridgeEnabled": active_bridge,
            }))
        }
    }
}

/// 场景 2a：用户在私聊中显式召唤另一款 Agent 做只读第二意见审查（零 CLI 工具注入）。
/// 立即返回 `{ callId }`，实际执行异步推进并通过 `bridge_event` + `agent_event`（隐藏会话）实时回报。
#[tauri::command]
async fn summon_agent(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    owner_session_id: String,
    target_kind: AgentKind,
    prompt: String,
    model: Option<String>,
    timeout_sec: Option<u64>,
) -> Result<serde_json::Value, String> {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return Err("召唤内容不能为空".into());
    }
    let owner_slot = state
        .get_slot(&owner_session_id)
        .ok_or_else(|| "主会话不存在或已关闭".to_string())?;
    let cwd = owner_slot.cwd.clone();
    let caller_kind = owner_slot.agent_kind;

    let call_id = format!("sum_{}_{}", now_ms(), &generate_instance_token()[..8]);
    let cancel_token = CancellationToken::new();
    let req = InvokeRequest {
        call_id: call_id.clone(),
        invoke_kind: "summon".into(),
        owner_session_id: owner_session_id.clone(),
        caller_kind,
        target_kind,
        cwd,
        prompt: trimmed.to_string(),
        access_mode: AccessMode::ReadOnly,
        model,
        depth: 1,
        session_chain: vec![owner_session_id.clone()],
        tool_call_id: None,
        timeout_sec: timeout_sec.unwrap_or(180).clamp(15, 600),
        claude_max_budget_usd: Some(0.5),
        cancel_token,
        emit_bridge_events: true,
        subagent_id: None,
        preferred_slot: None,
        approval_observer: None,
    };

    let pool = Arc::clone(state.inner());
    let app_clone = app.clone();
    let call_id_ret = call_id.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(err) = invoke_agent(&app_clone, &pool, req).await {
            let _ = app_clone.emit(
                "bridge_event",
                serde_json::json!({
                    "type": "call_finished",
                    "callId": call_id,
                    "kind": "summon",
                    "ownerSessionId": owner_session_id,
                    "workerSessionId": "",
                    "targetKind": target_kind,
                    "status": "error",
                    "reply": "",
                    "truncated": false,
                    "toolSummary": [],
                    "usage": null,
                    "durationMs": 0,
                    "error": err,
                }),
            );
        }
    });

    Ok(serde_json::json!({ "callId": call_id_ret }))
}

/// 取消指定 `callId` 的显式召唤或桥接调用。
#[tauri::command]
fn cancel_summon(state: State<'_, SharedRuntime>, call_id: String) -> bool {
    state.cancel_call(&call_id)
}

/// 切换指定会话的跨 Agent 自主桥接开关（Pi 下轮热生效；Claude/Codex/Agy 诚实告知需新会话生效）。
#[tauri::command]
fn set_session_bridge_enabled(
    state: State<'_, SharedRuntime>,
    session_id: String,
    enabled: bool,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    state.update_session_policy(&session_id, None, None, Some(enabled));
    let timing = if slot.agent_kind == AgentKind::Pi {
        "next_turn"
    } else {
        "new_session"
    };
    Ok(serde_json::json!({
        "enabled": enabled,
        "effectiveTiming": timing,
    }))
}

#[tauri::command]
async fn send_prompt(
    state: State<'_, SharedRuntime>,
    session_id: String,
    message: String,
    images: Option<Vec<serde_json::Value>>,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    let is_primary = matches!(slot.role, SessionRole::UserPrimary);
    if is_primary {
        // 人类消息清零连续自动唤醒计数与熔断状态，并标记父会话忙态防止运行中被自动唤醒打断
        runtime::wakeup::global_wakeup_coordinator().on_human_prompt(&session_id);
    }
    let acquired_lease = if is_primary && !rt.is_read_only_mode().await {
        match runtime::write_lease::global_write_leases().acquire_manual_for_primary(
            &slot.cwd,
            &session_id,
            format!("单聊 · {}", slot.agent_kind.label()),
        ) {
            Ok(()) => true,
            Err(e) => {
                runtime::wakeup::global_wakeup_coordinator()
                    .on_human_prompt_aborted_or_handled(&session_id);
                return Err(e);
            }
        }
    } else {
        false
    };
    let res = rt.send_prompt(message, images).await;
    let handled_locally = res
        .as_ref()
        .ok()
        .and_then(|v| v.get("disposition"))
        .and_then(|v| v.as_str())
        == Some("handled");
    if is_primary && (res.is_err() || handled_locally) {
        runtime::wakeup::global_wakeup_coordinator()
            .on_human_prompt_aborted_or_handled(&session_id);
    }
    if acquired_lease && (res.is_err() || handled_locally) {
        runtime::write_lease::global_write_leases().release_for_session(&session_id);
    }
    res
}

#[tauri::command]
async fn abort_session(state: State<'_, SharedRuntime>, session_id: String) -> Result<(), String> {
    // D4 铁律：abort 仅中止父会话当前轮并暂停自动唤醒，仅取消临时显式召唤，不强杀后台长程子代理
    let _ = state.cancel_ephemeral_children_of(&session_id);
    runtime::wakeup::global_wakeup_coordinator().pause_on_abort(&session_id);
    runtime::write_lease::global_write_leases().release_for_session(&session_id);
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.abort().await
}

#[tauri::command]
async fn send_steer(
    state: State<'_, SharedRuntime>,
    session_id: String,
    message: String,
    images: Option<Vec<serde_json::Value>>,
) -> Result<(), String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.steer(message, images).await
}

#[tauri::command]
async fn send_follow_up(
    state: State<'_, SharedRuntime>,
    session_id: String,
    message: String,
    images: Option<Vec<serde_json::Value>>,
) -> Result<(), String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.follow_up(message, images).await
}

#[tauri::command]
async fn stop_session(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<(), String> {
    bridge::tools::global_turn_budget().remove_session(&session_id);
    let _ = runtime::subagent::global_subagent_manager()
        .stop_all_for_owner(Some(&app), state.inner(), &session_id)
        .await;
    runtime::wakeup::global_wakeup_coordinator().remove_session(&session_id);
    let _ = state.cancel_children_of(&session_id);
    runtime::write_lease::global_write_leases().release_for_session(&session_id);
    let child_workers = state.take_workers_of_owner(&session_id);
    for w in child_workers {
        let mut rt = w.runtime.lock().await;
        let _ = rt.stop().await;
    }
    if let Some(slot) = state.remove_slot(&session_id) {
        let mut rt = slot.runtime.lock().await;
        rt.stop().await?;
    }
    Ok(())
}

/// 切换父会话自动唤醒开关。
#[tauri::command]
fn set_parent_auto_wake(
    session_id: String,
    enabled: bool,
) -> Result<runtime::wakeup::WakeupStateSnapshot, String> {
    Ok(runtime::wakeup::global_wakeup_coordinator().set_auto_wake(&session_id, enabled))
}

/// 熔断或暂停后人工点击恢复自动唤醒（清零连跳计数并立即检查投递待处理回执）。
#[tauri::command]
fn resume_parent_auto_wake(
    session_id: String,
) -> Result<runtime::wakeup::WakeupStateSnapshot, String> {
    Ok(runtime::wakeup::global_wakeup_coordinator().resume_auto_wake(&session_id))
}

/// 查询父会话当前自动唤醒状态与收件箱积压数。
#[tauri::command]
fn get_parent_wakeup_state(session_id: String) -> runtime::wakeup::WakeupStateSnapshot {
    runtime::wakeup::global_wakeup_coordinator().state_snapshot(&session_id)
}

/// 一键停止指定父会话下的全部后台子代理。
#[tauri::command]
async fn stop_all_subagents(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<u32, String> {
    Ok(runtime::subagent::global_subagent_manager()
        .stop_all_for_owner(Some(&app), state.inner(), &session_id)
        .await)
}

/// 列出指定父会话下全部子代理记录快照（传 `None` 时返回全部已持久化子代理）。
#[tauri::command]
fn list_subagents(session_id: Option<String>) -> Vec<runtime::subagent::SubagentRecord> {
    match session_id {
        Some(sid) if !sid.trim().is_empty() => {
            runtime::subagent::global_subagent_manager().list_for_owner(sid.trim())
        }
        _ => runtime::subagent::global_subagent_manager().list_all(),
    }
}

/// 读取单个子代理持久化详情、事件尾流与完整 `output.md` 产物。
#[tauri::command]
fn read_subagent_detail(
    subagent_id: String,
    tail_events: Option<usize>,
) -> Result<serde_json::Value, String> {
    runtime::subagent::global_subagent_manager()
        .read_detail(&subagent_id, tail_events.unwrap_or(50).clamp(1, 200))
}

/// 供右侧「代理」面板人工直连向指定子代理发送纠偏指令。
#[tauri::command]
async fn send_subagent_user_message(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    subagent_id: String,
    message: String,
    interrupt: Option<bool>,
) -> Result<serde_json::Value, String> {
    let trimmed = message.trim().to_string();
    if trimmed.is_empty() {
        return Err("发送内容不能为空".into());
    }
    runtime::subagent::global_subagent_manager()
        .send_user_message(
            &app,
            state.inner(),
            &subagent_id,
            trimmed,
            interrupt.unwrap_or(false),
        )
        .await
}

/// 供前端卡片/「代理」面板按 `subagentId` 停止单个异步子代理。
#[tauri::command]
async fn stop_subagent_cmd(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    subagent_id: String,
) -> Result<serde_json::Value, String> {
    runtime::subagent::global_subagent_manager()
        .stop_by_id(&app, state.inner(), &subagent_id)
        .await
}

/// 审阅 `mode="worktree"` 子代理独立分支变更 Diff。
#[tauri::command]
fn subagent_worktree_diff(
    subagent_id: String,
) -> Result<runtime::worktree::WorktreeDiffReport, String> {
    runtime::subagent::global_subagent_manager()
        .inspect_worktree_diff(None, &subagent_id)
        .map_err(|(_, e)| e)
}

/// 将 `mode="worktree"` 子代理分支合并回主工作区当前分支（自动检查主区干净、遇冲突中止并回报文件清单）。
#[tauri::command]
fn subagent_worktree_merge(
    app: tauri::AppHandle,
    subagent_id: String,
    commit_message: Option<String>,
    cleanup_after_merge: Option<bool>,
) -> Result<serde_json::Value, String> {
    runtime::subagent::global_subagent_manager()
        .merge_worktree(
            Some(&app),
            None,
            &subagent_id,
            commit_message.as_deref(),
            cleanup_after_merge.unwrap_or(false),
        )
        .map_err(|(_, e)| e)
}

/// 清理 `mode="worktree"` 子代理工作树与分支。
#[tauri::command]
fn subagent_worktree_cleanup(
    app: tauri::AppHandle,
    subagent_id: String,
    force: Option<bool>,
) -> Result<runtime::worktree::WorktreeCleanupResult, String> {
    runtime::subagent::global_subagent_manager()
        .cleanup_worktree(Some(&app), None, &subagent_id, force.unwrap_or(false))
        .map_err(|(_, e)| e)
}

// --- 模型与思考级别控制 (带 sessionId) ---

#[tauri::command]
async fn get_state(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.get_state().await
}

#[tauri::command]
async fn get_available_models(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.get_available_models().await
}

#[tauri::command]
async fn set_model(
    state: State<'_, SharedRuntime>,
    session_id: String,
    provider: String,
    model_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.set_model(provider, model_id).await
}

#[tauri::command]
async fn cycle_model(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.cycle_model().await
}

#[tauri::command]
async fn set_thinking_level(
    state: State<'_, SharedRuntime>,
    session_id: String,
    level: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.set_thinking_level(level).await
}

#[tauri::command]
async fn cycle_thinking_level(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.cycle_thinking_level().await
}

#[tauri::command]
async fn get_available_thinking_levels(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.get_available_thinking_levels().await
}

// --- 会话切换后加载 (历史/统计/重命名) ---

#[tauri::command]
async fn get_entries(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.get_entries().await
}

#[tauri::command]
async fn get_session_stats(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.get_session_stats().await
}

#[tauri::command]
async fn set_session_name(
    state: State<'_, SharedRuntime>,
    session_id: String,
    name: String,
) -> Result<(), String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.set_session_name(name).await
}

// --- extension_ui_request 响应 ---

#[tauri::command]
async fn send_extension_ui_response(
    state: State<'_, SharedRuntime>,
    session_id: String,
    id: String,
    payload: serde_json::Value,
) -> Result<(), String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.send_extension_ui_response(id, payload).await
}

/// 跨 Agent 统一提问引导回复响应 (Claude `AskUserQuestion` / Pi `extension_ui_request` / ACP & Codex 共用)
#[tauri::command]
async fn respond_user_prompt(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    session_id: String,
    request_id: String,
    response: UserPromptResponse,
) -> Result<(), String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let req_id_copy = request_id.clone();
    let res = {
        let mut rt = slot.runtime.lock().await;
        rt.respond_user_prompt(request_id, response).await
    };
    if runtime::write_lease::global_delegated_hub().mark_resolved(&session_id, &req_id_copy) {
        let _ = app.emit(
            "delegated_interaction",
            serde_json::json!({
                "type": "resolved",
                "targetSessionId": session_id,
                "requestId": req_id_copy,
            }),
        );
    }
    res
}

/// 统一工具权限审批响应 (Claude Code `can_use_tool` / ACP `session/request_permission` / Codex 共用)
#[tauri::command]
async fn respond_permission(
    app: tauri::AppHandle,
    state: State<'_, SharedRuntime>,
    session_id: String,
    request_id: String,
    allow: bool,
    reason: Option<String>,
    option_id: Option<String>,
) -> Result<(), String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let req_id_copy = request_id.clone();
    let res = {
        let mut rt = slot.runtime.lock().await;
        rt.respond_permission(request_id, allow, reason, option_id)
            .await
    };
    if runtime::write_lease::global_delegated_hub().mark_resolved(&session_id, &req_id_copy) {
        let _ = app.emit(
            "delegated_interaction",
            serde_json::json!({
                "type": "resolved",
                "targetSessionId": session_id,
                "requestId": req_id_copy,
            }),
        );
    }
    res
}

/// 运行中一键切换权限模式 (Claude / ACP / Codex)
#[tauri::command]
async fn set_permission_mode(
    state: State<'_, SharedRuntime>,
    session_id: String,
    mode: String,
) -> Result<serde_json::Value, String> {
    let slot = state.get_slot(&session_id).ok_or("session 不存在")?;
    let mut rt = slot.runtime.lock().await;
    rt.set_permission_mode(mode).await
}

/// 动态拉取可透传的 /命令 候选, 无活跃会话时返回空列表而非报错
#[tauri::command]
async fn get_commands(
    state: State<'_, SharedRuntime>,
    session_id: String,
) -> Result<serde_json::Value, String> {
    let Some(slot) = state.get_slot(&session_id) else {
        return Ok(serde_json::json!({ "commands": [] }));
    };
    let mut rt = slot.runtime.lock().await;
    rt.get_commands().await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            runtime::write_lease::global_write_leases().set_app_handle(app.handle().clone());
            let hub = Arc::new(AgentEventHub::new(app.handle().clone()));
            let pool: SharedRuntime = Arc::new(RuntimePool::new(hub));
            runtime::wakeup::global_wakeup_coordinator().init(app.handle().clone(), Arc::clone(&pool));
            app.manage(Arc::clone(&pool));

            // 0. 启动时清理历史遗留的临时无密钥 MCP 配置文件
            bridge::history::cleanup_stale_runtime_files();

            // 1. 拉起本地 127.0.0.1:0 控制面（供 Pi 控制扩展与 kitsune-mcp-bridge 转发 2 工具引擎）
            let pool_for_srv = Arc::clone(&pool);
            let app_for_srv = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let dispatcher = bridge::tools::create_http_tool_dispatcher(
                    app_for_srv,
                    Arc::clone(&pool_for_srv),
                );
                match bridge::server::start_bridge_server(pool_for_srv, Some(dispatcher)).await {
                    Ok(h) => eprintln!("[bridge_server] 监听就绪: {}", h.base_url),
                    Err(e) => eprintln!("[bridge_server] 启动失败: {e}"),
                }
            });

            // 2. 定时回收空闲超 4 分钟的桥接 Worker 释放内存
            let pool_for_reaper = Arc::clone(&pool);
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(60));
                interval.tick().await;
                loop {
                    interval.tick().await;
                    let idle = pool_for_reaper.take_idle_workers(IDLE_WORKER_TTL);
                    for slot in idle {
                        let mut rt = slot.runtime.lock().await;
                        let _ = rt.stop().await;
                    }
                }
            });

            // 3. 预热 Token 统计索引
            std::thread::Builder::new()
                .name("token-index-prewarm".into())
                .spawn(|| {
                    let t = Instant::now();
                    token_stats::prewarm();
                    eprintln!("[token-stats] 索引预热完成: {:?}", t.elapsed());
                })
                .ok();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            backends::list_available_agents,
            backends::catalog::list_agent_models,
            agents_config::read_agents_config, agents_config::write_agents_config,
            start_session, send_prompt, abort_session, stop_session,
            send_steer, send_follow_up,
            summon_agent, cancel_summon, list_runtime_budget, reclaim_idle_workers,
            set_parent_auto_wake, resume_parent_auto_wake, get_parent_wakeup_state,
            stop_all_subagents, list_subagents, read_subagent_detail,
            send_subagent_user_message, stop_subagent_cmd,
            subagent_worktree_diff, subagent_worktree_merge, subagent_worktree_cleanup,
            runtime::write_lease::list_write_leases,
            set_session_bridge_enabled,
            bridge::config::read_bridge_config, bridge::config::write_bridge_config,
            bridge::history::read_bridge_history,
            rooms::orchestrator::create_room, rooms::orchestrator::list_rooms,
            rooms::orchestrator::get_room_detail, rooms::orchestrator::update_room_meta,
            rooms::orchestrator::delete_room, rooms::orchestrator::send_room_message,
            rooms::orchestrator::confirm_room_relay, rooms::orchestrator::stop_room_all,
            get_state, get_available_models, set_model, cycle_model,
            set_thinking_level, cycle_thinking_level, get_available_thinking_levels,
            get_entries, get_session_stats, set_session_name,
            send_extension_ui_response, respond_user_prompt, respond_permission, set_permission_mode, get_commands,
            session_fs::list_projects_and_sessions, session_fs::delete_session_file,
            session_fs::read_file_for_context, session_fs::list_skills_and_packages,
            session_fs::get_session_file_mtime,
            session_fs::get_session_cost_breakdown,
            session_fs::list_dir, session_fs::read_session_entries_public,
            session_fs::list_files_recursive,
            search::search_files,
            local_path::resolve_local_path, local_path::read_text_file,
            local_path::open_local_path, local_path::reveal_local_path, local_path::open_external_url,
            git::git_status, git::git_diff, git::git_branches, git::git_worktrees,
            git::git_log, git::git_graph_log, git::git_show,
            git::git_stage, git::git_unstage, git::git_commit, git::git_checkout,
            capture::capture_screenshot,
            attach::read_clipboard_attachments, attach::resolve_attachment_paths,
            token_stats::get_token_stats,
            behavior_stats::get_behavior_stats, behavior_stats::get_session_behavior,
            subagent_fleet::list_fleet_runs, subagent_fleet::read_fleet_run_detail,
            models_config::read_models_config, models_config::write_models_config,
            settings_config::read_session_defaults, settings_config::write_session_defaults,
            provider_probe::probe_provider_models,
            discard_warm_runtime, app_version,
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                if window.label() != "main" {
                    return;
                }
                if let Some(state) = window.app_handle().try_state::<SharedRuntime>() {
                    let pool = Arc::clone(state.inner());
                    tauri::async_runtime::spawn(async move {
                        pool.stop_all().await;
                    });
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
