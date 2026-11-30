//! 通用 ACP (Agent Client Protocol) v1 后端驱动。
//!
//! 首个内置预设为 **Antigravity CLI (`agy acp`)**; 任何遵循 ACP v1 (JSON-RPC 2.0 over stdio)
//! 的 CLI 均可经 `AcpLaunchSpec` 复用本驱动, 无需另写协议层。
//!
//! 并发铁律:
//! - `session/prompt` 是覆盖整轮执行的长 RPC, `send_prompt` 写完请求即释放 `RuntimePool` 锁,
//!   由后台 task 等待 `oneshot` 并在结束时 emit `TurnSettled`, 保证 `abort` (`session/cancel`)
//!   与工具权限审批 (`respond_permission`) 永不被锁死。

pub mod history;
pub mod protocol;

use crate::backends::plan::{PlanSnapshot, PlanTracker};
use crate::backends::process::{build_cli_command, kill_process_tree, strip_newline};
use crate::backends::{
    AgentKind, MessageUsage, NotifyLevel, PermissionOption, SpawnOptions, UnifiedEvent,
    UserPromptResponse,
};
use crate::runtime::event_hub::EventSink;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{oneshot, Mutex};

const ACP_INIT_TIMEOUT_SECS: u64 = 15;
const ACP_SESSION_TIMEOUT_SECS: u64 = 30;
const STDERR_TAIL_LIMIT: usize = 8;

type PendingRpc = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;
type StderrTail = Arc<Mutex<VecDeque<String>>>;

struct PendingAcpPermission {
    rpc_id: Value,
    options: Vec<PermissionOption>,
}

/// ACP 会话实时遥测统计 (由 `usage_update`、`session/prompt` 结算与历史 transcript 共同维护)。
#[derive(Debug, Clone, Default)]
struct AcpSessionStats {
    context_used: Option<u64>,
    context_window: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    user_messages: u64,
    assistant_messages: u64,
}

impl AcpSessionStats {
    fn apply_usage_update(&mut self, uu: protocol::AcpUsageUpdate) {
        if uu.size > 0 {
            self.context_window = uu.size;
        }
        // 新会话首轮启动前 ACP 可能推送 used=0 占位帧, 仅在 used>0 时更新已用上下文
        if uu.used > 0 {
            self.context_used = Some(uu.used);
        }
    }

    fn apply_prompt_usage(&mut self, u: &MessageUsage) {
        self.input_tokens += u.input;
        self.output_tokens += u.output;
        self.cache_read_tokens += u.cache_read;
        self.cache_write_tokens += u.cache_write;
        self.assistant_messages += 1;
        if self.context_used.is_none() {
            let fallback = u.input + u.cache_read + u.cache_write;
            if fallback > 0 {
                self.context_used = Some(fallback);
            }
        }
    }

    /// 用历史 `transcript.jsonl` 补齐之前轮次的累计 token 与消息数，不覆盖 `usage_update` 的权威上下文值。
    fn merge_transcript_stats(&mut self, tr: &history::AgyTranscriptStats) {
        if self.input_tokens == 0 && self.output_tokens == 0 && self.cache_read_tokens == 0 {
            self.input_tokens = tr.input_tokens;
            self.output_tokens = tr.output_tokens;
            self.cache_read_tokens = tr.cache_read_tokens;
            self.user_messages = tr.user_messages;
            self.assistant_messages = tr.assistant_messages;
        }
        if self.context_used.is_none() {
            self.context_used = tr.last_context_tokens;
        }
    }

    fn to_stats_json(&self) -> Value {
        let total = self.input_tokens
            + self.output_tokens
            + self.cache_read_tokens
            + self.cache_write_tokens;
        let mut obj = serde_json::Map::new();
        if let Some(used) = self.context_used {
            let window = self.context_window;
            let percent = if window > 0 {
                Some(((used as f64) / (window as f64) * 100.0).clamp(0.0, 100.0))
            } else {
                None
            };
            obj.insert(
                "contextUsage".into(),
                json!({
                    "tokens": used,
                    "contextWindow": window,
                    "percent": percent,
                }),
            );
        }
        if total > 0 || self.user_messages > 0 || self.assistant_messages > 0 {
            obj.insert(
                "tokens".into(),
                json!({
                    "input": self.input_tokens,
                    "output": self.output_tokens,
                    "cacheRead": self.cache_read_tokens,
                    "cacheWrite": self.cache_write_tokens,
                    "total": total,
                }),
            );
            obj.insert("cost".into(), json!(0.0));
            obj.insert("userMessages".into(), json!(self.user_messages));
            obj.insert("assistantMessages".into(), json!(self.assistant_messages));
            obj.insert(
                "totalMessages".into(),
                json!(self.user_messages + self.assistant_messages),
            );
        }
        Value::Object(obj)
    }
}

/// 启动任意 ACP 兼容 CLI 的配置规格。
pub struct AcpLaunchSpec {
    pub kind: AgentKind,
    pub program: String,
    pub args: Vec<String>,
}

impl AcpLaunchSpec {
    pub fn agy(cli_override: Option<String>) -> Self {
        let program = cli_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "agy".to_string());
        Self {
            kind: AgentKind::Agy,
            program,
            args: vec!["acp".to_string()],
        }
    }
}

pub struct AcpBackend {
    sink: EventSink,
    acp_session_id: String,
    session_path: Option<String>,
    config: Arc<Mutex<protocol::AcpSessionConfig>>,
    stats: Arc<Mutex<AcpSessionStats>>,
    initial_entries: Vec<Value>,
    initial_plan: Option<PlanSnapshot>,
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: PendingRpc,
    pending_permissions: Arc<Mutex<HashMap<String, PendingAcpPermission>>>,
    /// 预留: ACP 反向结构化提问请求的 JSON-RPC id 映射 (`request_key` → `rpc_id`)
    pending_prompts: Arc<Mutex<HashMap<String, Value>>>,
    stderr_tail: StderrTail,
    id_counter: Arc<AtomicU64>,
    host_turbo: Arc<AtomicBool>,
}

fn extract_prompt_usage(result: &Value) -> Option<MessageUsage> {
    let u = result.get("usage")?;
    let input = u.get("inputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let output = u.get("outputTokens").and_then(|v| v.as_u64()).unwrap_or(0);
    let cache_read = u
        .get("cachedReadTokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_write = u
        .get("cachedWriteTokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    if input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
        return None;
    }
    Some(MessageUsage {
        input,
        output,
        cache_read,
        cache_write,
        cost: None,
        cost_detail: None,
    })
}

impl AcpBackend {
    pub async fn spawn(
        sink: EventSink,
        cwd: String,
        spec: AcpLaunchSpec,
        resume_session_id: Option<String>,
        opts: SpawnOptions,
    ) -> Result<Self, String> {
        let arg_refs: Vec<&str> = spec.args.iter().map(String::as_str).collect();
        let mut cmd = build_cli_command(&spec.program, &arg_refs);
        cmd.current_dir(&cwd);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "启动 {} ({}) 失败: {e}。可在设置 → Agent 运行时中检查或覆盖可执行文件路径",
                spec.kind.label(),
                spec.program
            )
        })?;

        let stdin = Arc::new(Mutex::new(
            child
                .stdin
                .take()
                .ok_or_else(|| format!("无法获取 {} stdin", spec.program))?,
        ));
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("无法获取 {} stdout", spec.program))?;
        let stderr = child.stderr.take();

        let pending: PendingRpc = Arc::new(Mutex::new(HashMap::new()));
        let pending_for_reader = pending.clone();
        let pending_permissions: Arc<Mutex<HashMap<String, PendingAcpPermission>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let perms_for_reader = pending_permissions.clone();
        let pending_prompts: Arc<Mutex<HashMap<String, Value>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let prompts_for_reader = pending_prompts.clone();
        let perm_counter = Arc::new(AtomicU64::new(0));
        let config: Arc<Mutex<protocol::AcpSessionConfig>> =
            Arc::new(Mutex::new(protocol::AcpSessionConfig::default()));
        let config_for_reader = config.clone();
        let stats: Arc<Mutex<AcpSessionStats>> = Arc::new(Mutex::new(AcpSessionStats::default()));
        let stats_for_reader = stats.clone();
        // `session/load` 期间缓冲历史回放帧，避免在前端尚未建好 session store 时提前 emit 被丢弃
        let replay_buffer: Arc<Mutex<Option<Vec<Value>>>> = Arc::new(Mutex::new(None));
        let replay_for_reader = replay_buffer.clone();

        let sink_for_reader = sink.clone();
        let stdin_for_reader = stdin.clone();
        let auto_allow_bridge_mcp = opts.acp_auto_allow_bridge_mcp;
        let host_turbo = Arc::new(AtomicBool::new(false));
        let host_turbo_for_reader = Arc::clone(&host_turbo);
        let kind = spec.kind;
        let kind_label = kind.label().to_string();

        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::with_capacity(8192);
            let mut tool_plan_tracker = PlanTracker::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) => {
                        sink_for_reader.emit(UnifiedEvent::ProcessExit {
                            agent_kind: kind,
                            message: format!("{kind_label} (ACP) 进程已退出"),
                        });
                        break;
                    }
                    Ok(_) => {
                        let line = strip_newline(&buf);
                        if line.is_empty() {
                            continue;
                        }
                        let Ok(frame) = serde_json::from_slice::<Value>(line) else {
                            continue;
                        };

                        let has_method = frame.get("method").and_then(|v| v.as_str());
                        let rpc_id = frame.get("id");

                        match (has_method, rpc_id) {
                            // 1. Response 帧 (无 method, 有 id) → 唤醒 pending oneshot
                            (None, Some(id_val)) => {
                                if let Some(num_id) = id_val.as_u64() {
                                    let mut guard = pending_for_reader.lock().await;
                                    if let Some(tx) = guard.remove(&num_id) {
                                        let _ = tx.send(frame);
                                    }
                                }
                            }
                            // 2. Agent 反向请求 (有 method 且有 id) → 权限审批
                            (Some("session/request_permission"), Some(id_val)) => {
                                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                                let req_key = format!(
                                    "acp-perm-{}",
                                    perm_counter.fetch_add(1, Ordering::SeqCst)
                                );
                                let payload = protocol::translate_acp_permission_request(
                                    req_key.clone(),
                                    &params,
                                );
                                // 宿主 Turbo 模式放行全部权限请求；非 Turbo 时若开启 auto_allow_bridge_mcp，按真实 toolCall.name 自动放行 kitsune_bridge MCP 工具
                                let allow_automatically = host_turbo_for_reader.load(Ordering::SeqCst)
                                    || (auto_allow_bridge_mcp
                                        && protocol::is_bridge_mcp_permission_request(&params));
                                if allow_automatically {
                                    let resp = protocol::build_permission_response(
                                        id_val.clone(),
                                        true,
                                        None,
                                        &payload.options,
                                    );
                                    if let Ok(text) = serde_json::to_string(&resp) {
                                        let mut s = stdin_for_reader.lock().await;
                                        let _ = s.write_all(text.as_bytes()).await;
                                        let _ = s.write_all(b"\n").await;
                                        let _ = s.flush().await;
                                    }
                                    continue;
                                }
                                perms_for_reader.lock().await.insert(
                                    req_key,
                                    PendingAcpPermission {
                                        rpc_id: id_val.clone(),
                                        options: payload.options.clone(),
                                    },
                                );
                                sink_for_reader
                                    .emit(UnifiedEvent::PermissionRequest { request: payload });
                            }
                            // 2b. 预留: Agent 反向结构化提问请求 (`session/request_user_input` / `session/elicit`)
                            (
                                Some("session/request_user_input" | "session/elicit"),
                                Some(id_val),
                            ) => {
                                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                                let req_key = format!(
                                    "acp-prompt-{}",
                                    perm_counter.fetch_add(1, Ordering::SeqCst)
                                );
                                if let Some(prompt_req) =
                                    protocol::translate_acp_user_prompt_request(
                                        req_key.clone(),
                                        &params,
                                    )
                                {
                                    prompts_for_reader
                                        .lock()
                                        .await
                                        .insert(req_key, id_val.clone());
                                    sink_for_reader
                                        .emit(UnifiedEvent::UserPrompt { request: prompt_req });
                                }
                            }
                            // 3. Notification: session/update → 同步配置/用量快照并按是否处于回放期分流
                            (Some("session/update"), None) => {
                                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                                let mut is_replaying = false;
                                if let Some(update) = params.get("update") {
                                    match update.get("sessionUpdate").and_then(|v| v.as_str()) {
                                        Some("config_option_update") => {
                                            if let Some(arr) = update
                                                .get("configOptions")
                                                .and_then(|v| v.as_array())
                                            {
                                                let mut guard = config_for_reader.lock().await;
                                                protocol::apply_config_options(&mut guard, arr);
                                            }
                                        }
                                        Some("usage_update") => {
                                            if let Some(uu) = protocol::parse_usage_update(update) {
                                                stats_for_reader.lock().await.apply_usage_update(uu);
                                            }
                                        }
                                        Some("current_mode_update") => {
                                            if let Some(mode_id) = update
                                                .get("currentModeId")
                                                .and_then(|v| v.as_str())
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty())
                                            {
                                                config_for_reader.lock().await.current_mode_id =
                                                    Some(mode_id.to_string());
                                                if replay_for_reader.lock().await.is_none() {
                                                    let reported_mode =
                                                        if host_turbo_for_reader.load(Ordering::SeqCst) {
                                                            protocol::ACP_TURBO_MODE.to_string()
                                                        } else {
                                                            mode_id.to_string()
                                                        };
                                                    sink_for_reader.emit(
                                                        UnifiedEvent::SessionMeta {
                                                            session_path: None,
                                                            remote_session_id: None,
                                                            model: None,
                                                            permission_mode: Some(reported_mode),
                                                        },
                                                    );
                                                }
                                            }
                                        }
                                        _ => {}
                                    }

                                    let mut rb = replay_for_reader.lock().await;
                                    if let Some(buf) = rb.as_mut() {
                                        buf.push(update.clone());
                                        is_replaying = true;
                                    }
                                }
                                if !is_replaying {
                                    for ev in protocol::translate_acp_update(&params) {
                                        let extra_plan = match &ev {
                                            UnifiedEvent::ToolStart {
                                                tool_call_id,
                                                tool_name,
                                                args,
                                            } => tool_plan_tracker.ingest_tool_start(
                                                tool_call_id,
                                                tool_name,
                                                args,
                                            ),
                                            UnifiedEvent::ToolEnd {
                                                tool_call_id,
                                                result,
                                                ..
                                            } => tool_plan_tracker
                                                .ingest_tool_end(tool_call_id, result),
                                            _ => None,
                                        };
                                        sink_for_reader.emit(ev);
                                        if let Some(plan) = extra_plan {
                                            sink_for_reader
                                                .emit(UnifiedEvent::PlanUpdate { plan });
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(e) => {
                        eprintln!("[acp_backend] 读 stdout 出错: {e}");
                        break;
                    }
                }
            }
        });

        let stderr_tail: StderrTail = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL_LIMIT)));
        if let Some(stderr) = stderr {
            let tail_for_reader = stderr_tail.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::with_capacity(1024);
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf).await {
                        Ok(0) => break,
                        Ok(_) => {
                            let s = String::from_utf8_lossy(&buf);
                            let line = s.trim_end();
                            eprintln!("[acp stderr] {line}");
                            if !line.trim().is_empty() {
                                let mut guard = tail_for_reader.lock().await;
                                if guard.len() >= STDERR_TAIL_LIMIT {
                                    guard.pop_front();
                                }
                                guard.push_back(line.to_string());
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }

        let id_counter = Arc::new(AtomicU64::new(1));
        let mut backend = Self {
            sink,
            acp_session_id: String::new(),
            session_path: None,
            config,
            stats,
            initial_entries: Vec::new(),
            initial_plan: None,
            child,
            stdin,
            pending,
            pending_permissions,
            pending_prompts,
            stderr_tail,
            id_counter,
            host_turbo,
        };

        // 握手 1: initialize
        let init_id = backend.next_id();
        let init_resp = match backend
            .send_rpc_wait(
                protocol::build_initialize_request(init_id),
                init_id,
                ACP_INIT_TIMEOUT_SECS,
            )
            .await
        {
            Ok(resp) => resp,
            Err(e) => {
                let diag = backend.stderr_summary().await;
                let _ = backend.stop().await;
                return Err(format!("ACP initialize 握手失败: {e}{diag}"));
            }
        };
        if let Some(err) = init_resp.get("error") {
            let diag = backend.stderr_summary().await;
            let _ = backend.stop().await;
            return Err(format!("ACP initialize 返回错误: {err}{diag}"));
        }

        // 握手 2: session/load (若有历史路径或 ID) 或 session/new
        let resume_id = resume_session_id
            .as_deref()
            .and_then(history::extract_agy_session_id);
        let (acp_sid, parsed_cfg, initial_entries, initial_plan) = if let Some(rid) = resume_id {
            *replay_buffer.lock().await = Some(Vec::new());
            let lid = backend.next_id();
            let load_res = backend
                .send_rpc_wait(
                    protocol::build_session_load_request_with_mcp(
                        lid,
                        &rid,
                        &cwd,
                        &opts.acp_mcp_servers,
                    ),
                    lid,
                    ACP_SESSION_TIMEOUT_SECS,
                )
                .await;
            let replayed = replay_buffer.lock().await.take().unwrap_or_default();
            match load_res {
                Ok(resp) if resp.get("error").is_none() => {
                    let cfg = resp
                        .get("result")
                        .map(protocol::parse_session_config)
                        .unwrap_or_default();
                    let mut entries = protocol::replay_updates_to_entries(&replayed);
                    if entries.is_empty() {
                        entries = history::read_agy_transcript_entries(&rid);
                    }
                    let plan = protocol::extract_active_plan_from_updates(&replayed)
                        .or_else(|| crate::backends::plan::derive_active_plan_from_entries(&entries));
                    // 用 transcript 历史补齐累计 token 与消息数（不覆盖 usage_update 的权威上下文值）
                    let tr_stats = history::read_agy_transcript_stats(&rid);
                    backend.stats.lock().await.merge_transcript_stats(&tr_stats);
                    (rid, cfg, entries, plan)
                }
                _ => {
                    let (sid, cfg) = backend
                        .create_new_acp_session(&cwd, &opts.acp_mcp_servers)
                        .await?;
                    (sid, cfg, Vec::new(), None)
                }
            }
        } else {
            let (sid, cfg) = backend
                .create_new_acp_session(&cwd, &opts.acp_mcp_servers)
                .await?;
            (sid, cfg, Vec::new(), None)
        };
        backend.acp_session_id = acp_sid.clone();
        backend.session_path = history::agy_conversation_db_path(&acp_sid);
        backend.initial_entries = initial_entries;
        backend.initial_plan = initial_plan;
        let meta_model = parsed_cfg.current_model_id.clone();
        let meta_mode = parsed_cfg.current_mode_id.clone();
        if !parsed_cfg.models.is_empty() {
            let thought_levels = parsed_cfg.effective_thought_levels();
            let current_thought = parsed_cfg.current_thought_level.clone();
            let catalog_opts = parsed_cfg
                .models
                .iter()
                .map(|m| crate::backends::catalog::AgentModelOption {
                    id: m.value.clone(),
                    name: m.name.clone(),
                    provider: Some("agy".into()),
                    thinking_levels: thought_levels.clone(),
                    default_thinking: current_thought.clone(),
                    is_default: meta_model.as_deref() == Some(m.value.as_str()),
                })
                .collect();
            crate::backends::catalog::record_live_models(spec.kind, catalog_opts);
        }
        *backend.config.lock().await = parsed_cfg;

        backend.sink.emit(UnifiedEvent::SessionMeta {
            session_path: backend.session_path.clone(),
            remote_session_id: Some(acp_sid),
            model: meta_model,
            permission_mode: meta_mode,
        });

        Ok(backend)
    }

    pub fn acp_session_id(&self) -> &str {
        &self.acp_session_id
    }

    async fn stderr_summary(&self) -> String {
        let guard = self.stderr_tail.lock().await;
        if guard.is_empty() {
            String::new()
        } else {
            let joined: Vec<&str> = guard.iter().map(String::as_str).collect();
            format!(" (stderr: {})", joined.join(" | "))
        }
    }

    async fn create_new_acp_session(
        &mut self,
        cwd: &str,
        mcp_servers: &[Value],
    ) -> Result<(String, protocol::AcpSessionConfig), String> {
        let sid_req = self.next_id();
        let resp = match self
            .send_rpc_wait(
                protocol::build_session_new_request_with_mcp(sid_req, cwd, mcp_servers),
                sid_req,
                ACP_SESSION_TIMEOUT_SECS,
            )
            .await
        {
            Ok(resp) => resp,
            Err(e) => {
                let diag = self.stderr_summary().await;
                let _ = self.stop().await;
                return Err(format!("ACP session/new 失败: {e}{diag}"));
            }
        };
        if let Some(err) = resp.get("error") {
            let diag = self.stderr_summary().await;
            let _ = self.stop().await;
            return Err(format!("ACP session/new 返回错误: {err}{diag}"));
        }
        let result = resp.get("result");
        let Some(sid) = result
            .and_then(|r| r.get("sessionId"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        else {
            let diag = self.stderr_summary().await;
            let _ = self.stop().await;
            return Err(format!("ACP session/new 未返回 sessionId{diag}"));
        };
        let cfg = result
            .map(protocol::parse_session_config)
            .unwrap_or_default();
        Ok((sid, cfg))
    }

    fn next_id(&self) -> u64 {
        self.id_counter.fetch_add(1, Ordering::SeqCst)
    }

    async fn write_frame(&self, frame: &Value) -> Result<(), String> {
        let line = serde_json::to_string(frame).map_err(|e| e.to_string())?;
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("写 ACP stdin 失败: {e}"))?;
        stdin
            .write_all(b"\n")
            .await
            .map_err(|e| format!("写换行失败: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("flush ACP stdin 失败: {e}"))?;
        Ok(())
    }

    async fn send_rpc_wait(
        &self,
        frame: Value,
        id: u64,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        self.write_frame(&frame).await?;
        match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => {
                self.pending.lock().await.remove(&id);
                Err("ACP 响应通道关闭".into())
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!("等待 ACP 响应超时 ({timeout_secs}s)"))
            }
        }
    }

    /// 异步非阻塞发送 `session/prompt`:
    /// 立刻释放全局 RuntimePool 锁, 独立 task 等待整轮完成并 emit `TurnSettled`。
    pub async fn send_prompt(
        &mut self,
        message: String,
        images: Option<Vec<Value>>,
    ) -> Result<Value, String> {
        let req_id = self.next_id();
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(req_id, tx);

        // 先行通知前端进入流式气泡占位
        self.sink.emit(UnifiedEvent::TurnStart);
        self.sink
            .emit(UnifiedEvent::AssistantStart { message_id: None });

        let frame = protocol::build_session_prompt_request(
            req_id,
            &self.acp_session_id,
            &message,
            images.as_deref(),
        );
        if let Err(e) = self.write_frame(&frame).await {
            self.pending.lock().await.remove(&req_id);
            self.sink.emit(UnifiedEvent::TurnSettled);
            return Err(e);
        }
        self.stats.lock().await.user_messages += 1;

        let sink = self.sink.clone();
        let stats_for_task = self.stats.clone();
        tokio::spawn(async move {
            let mut usage = None;
            let mut stop_reason = None;
            let mut error_message = None;
            match rx.await {
                Ok(resp) => {
                    if let Some(err) = resp.get("error") {
                        let msg = err
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("ACP 执行失败");
                        error_message = Some(msg.to_string());
                        sink.emit(UnifiedEvent::Notice {
                            id: None,
                            notify_type: NotifyLevel::Error,
                            message: msg.to_string(),
                            from_extension: false,
                        });
                    } else if let Some(result) = resp.get("result") {
                        usage = extract_prompt_usage(result);
                        if let Some(ref u) = usage {
                            stats_for_task.lock().await.apply_prompt_usage(u);
                        }
                        stop_reason = result
                            .get("stopReason")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                    }
                }
                Err(_) => {}
            }
            sink.emit(UnifiedEvent::AssistantEnd {
                usage,
                stop_reason,
                error_message,
            });
            sink.emit(UnifiedEvent::TurnSettled);
        });

        Ok(json!({ "disposition": "started" }))
    }

    pub async fn abort(&mut self) -> Result<(), String> {
        let notif = protocol::build_session_cancel_notification(&self.acp_session_id);
        self.write_frame(&notif).await
    }

    pub async fn respond_permission(
        &mut self,
        request_id: String,
        allow: bool,
        option_id: Option<String>,
    ) -> Result<(), String> {
        let pending = self
            .pending_permissions
            .lock()
            .await
            .remove(&request_id)
            .ok_or_else(|| "未找到对应的 ACP 权限请求".to_string())?;
        let resp = protocol::build_permission_response(
            pending.rpc_id,
            allow,
            option_id.as_deref(),
            &pending.options,
        );
        self.write_frame(&resp).await
    }

    pub async fn respond_user_prompt(
        &mut self,
        request_id: String,
        response: UserPromptResponse,
    ) -> Result<(), String> {
        let rpc_id = self
            .pending_prompts
            .lock()
            .await
            .remove(&request_id)
            .ok_or_else(|| "未找到对应的 ACP 引导提问请求".to_string())?;
        let resp = protocol::build_acp_user_prompt_response(rpc_id, response);
        self.write_frame(&resp).await
    }

    pub async fn current_permission_mode(&self) -> Option<String> {
        if self.host_turbo.load(Ordering::SeqCst) {
            return Some(protocol::ACP_TURBO_MODE.to_string());
        }
        self.config.lock().await.current_mode_id.clone()
    }

    pub async fn available_permission_modes(&self) -> Vec<String> {
        let server_modes = self.config.lock().await.mode_ids();
        protocol::merge_available_modes_with_turbo(&server_modes)
    }

    async fn send_config_option_change(&mut self, config_id: &str, value: &str) -> Result<(), String> {
        let req_id = self.next_id();
        let req = protocol::build_set_config_option_request(
            req_id,
            &self.acp_session_id,
            config_id,
            value,
        );
        let resp = self
            .send_rpc_wait(req, req_id, 15)
            .await
            .map_err(|e| format!("ACP 设置 {config_id} 失败: {e}"))?;
        if let Some(err) = resp.get("error") {
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| err.to_string());
            return Err(format!("ACP 设置 {config_id} 返回错误: {msg}"));
        }
        if let Some(arr) = resp
            .get("result")
            .and_then(|r| r.get("configOptions"))
            .and_then(|v| v.as_array())
        {
            let mut guard = self.config.lock().await;
            protocol::apply_config_options(&mut guard, arr);
        }
        Ok(())
    }

    pub async fn get_available_models(&mut self) -> Result<Value, String> {
        let cfg = self.config.lock().await;
        let mut models: Vec<Value> = cfg
            .models
            .iter()
            .map(|m| {
                json!({
                    "id": m.value,
                    "name": m.name,
                    "provider": "agy",
                })
            })
            .collect();
        if let Some(cur) = cfg.current_model_id.as_deref() {
            if !cfg.models.iter().any(|m| m.value == cur) {
                models.insert(0, json!({ "id": cur, "name": cur, "provider": "agy" }));
            }
        }
        Ok(json!({ "models": models }))
    }

    pub async fn set_model(&mut self, _provider: String, model_id: String) -> Result<Value, String> {
        let config_id = self.config.lock().await.model_config_id.clone();
        if let Some(cid) = config_id {
            self.send_config_option_change(&cid, &model_id).await?;
        } else {
            let req_id = self.next_id();
            let req = protocol::build_set_model_request(req_id, &self.acp_session_id, &model_id);
            let resp = self
                .send_rpc_wait(req, req_id, 15)
                .await
                .map_err(|e| format!("ACP 切换模型失败: {e}"))?;
            if let Some(err) = resp.get("error") {
                return Err(format!("ACP 切换模型返回错误: {err}"));
            }
            self.config.lock().await.current_model_id = Some(model_id.clone());
        }

        let cfg = self.config.lock().await;
        let id = cfg.current_model_id.clone().unwrap_or(model_id);
        let name = cfg.display_name_for_model(&id);
        Ok(json!({
            "id": id,
            "name": name,
            "provider": "agy",
        }))
    }

    pub async fn get_available_thinking_levels(&mut self) -> Result<Value, String> {
        let cfg = self.config.lock().await;
        Ok(json!({
            "levels": cfg.effective_thought_levels(),
            "current": cfg.effective_thought_level(),
        }))
    }

    pub async fn set_thinking_level(&mut self, level: String) -> Result<Value, String> {
        let (config_id, allowed) = {
            let cfg = self.config.lock().await;
            (cfg.thought_config_id.clone(), cfg.effective_thought_levels())
        };
        if allowed.len() == 1 && allowed[0] == "off" {
            return Err("当前模型不支持调节思考强度".into());
        }
        if !allowed.iter().any(|lv| lv == &level) {
            return Err(format!(
                "当前模型不支持的思考等级: {level}（可选: {}）",
                allowed.join(", ")
            ));
        }
        let cid = config_id.ok_or_else(|| "当前 ACP 会话未声明思考等级配置项".to_string())?;
        self.send_config_option_change(&cid, &level).await?;
        let current = self.config.lock().await.effective_thought_level();
        Ok(json!({ "level": current }))
    }

    pub async fn cycle_thinking_level(&mut self) -> Result<Value, String> {
        let (levels, cur) = {
            let cfg = self.config.lock().await;
            (cfg.effective_thought_levels(), cfg.effective_thought_level())
        };
        if levels.len() <= 1 {
            return Ok(json!({ "level": cur }));
        }
        let next_idx = levels
            .iter()
            .position(|lv| lv == &cur)
            .map(|i| (i + 1) % levels.len())
            .unwrap_or(0);
        let next = levels[next_idx].clone();
        self.set_thinking_level(next).await
    }

    async fn send_backend_mode_change(
        &mut self,
        config_id: Option<&str>,
        target_mode: &str,
    ) -> Result<(), String> {
        if let Some(cid) = config_id {
            self.send_config_option_change(cid, target_mode).await?;
        } else {
            let req_id = self.next_id();
            let req = protocol::build_set_mode_request(req_id, &self.acp_session_id, target_mode);
            let resp = self
                .send_rpc_wait(req, req_id, 15)
                .await
                .map_err(|e| format!("ACP 切换权限模式失败: {e}"))?;
            if let Some(err) = resp.get("error") {
                return Err(format!("ACP 切换权限模式返回错误: {err}"));
            }
            self.config.lock().await.current_mode_id = Some(target_mode.to_string());
        }
        Ok(())
    }

    pub async fn set_permission_mode(&mut self, mode: String) -> Result<Value, String> {
        let (config_id, server_modes) = {
            let cfg = self.config.lock().await;
            (cfg.mode_config_id.clone(), cfg.mode_ids())
        };

        if mode == protocol::ACP_TURBO_MODE {
            let prev_turbo = self.host_turbo.swap(true, Ordering::SeqCst);
            if let Some(backing) = protocol::backing_mode_for_turbo(&server_modes) {
                if let Err(e) = self
                    .send_backend_mode_change(config_id.as_deref(), backing)
                    .await
                {
                    self.host_turbo.store(prev_turbo, Ordering::SeqCst);
                    return Err(e);
                }
            }
            return Ok(json!({ "permissionMode": protocol::ACP_TURBO_MODE }));
        }

        if !server_modes.is_empty() && !server_modes.iter().any(|m| m == &mode) {
            let allowed = protocol::merge_available_modes_with_turbo(&server_modes);
            return Err(format!(
                "不支持的权限模式: {mode}（可选: {}）",
                allowed.join(", ")
            ));
        }

        let prev_turbo = self.host_turbo.swap(false, Ordering::SeqCst);
        if let Err(e) = self
            .send_backend_mode_change(config_id.as_deref(), &mode)
            .await
        {
            // 切往只读 plan 模式失败时保持关闭 Turbo，确保 Fail-Closed
            if mode != "plan" {
                self.host_turbo.store(prev_turbo, Ordering::SeqCst);
            }
            return Err(e);
        }

        let current = self.current_permission_mode().await.unwrap_or(mode);
        Ok(json!({ "permissionMode": current }))
    }

    pub fn take_initial_entries(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.initial_entries)
    }

    pub fn take_initial_plan(&mut self) -> Option<PlanSnapshot> {
        self.initial_plan.take()
    }

    pub fn session_path(&self) -> Option<String> {
        self.session_path.clone()
    }

    pub async fn get_state(&mut self) -> Result<Value, String> {
        let permission_mode = self.current_permission_mode().await;
        let cfg = self.config.lock().await;
        let model = cfg.current_model_id.as_ref().map(|id| {
            json!({
                "id": id,
                "name": cfg.display_name_for_model(id),
                "provider": "agy",
            })
        });
        Ok(json!({
            "remoteSessionId": self.acp_session_id,
            "sessionFile": self.session_path,
            "model": model,
            "thinkingLevel": cfg.effective_thought_level(),
            "permissionMode": permission_mode,
        }))
    }

    pub async fn get_entries(&mut self) -> Result<Value, String> {
        let entries = history::read_agy_transcript_entries(&self.acp_session_id);
        Ok(json!({ "entries": entries }))
    }

    pub async fn get_session_stats(&mut self) -> Result<Value, String> {
        let st = self.stats.lock().await;
        Ok(st.to_stats_json())
    }

    pub async fn stop(&mut self) -> Result<(), String> {
        kill_process_tree(&mut self.child).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_session_stats_combines_usage_update_and_prompt_usage() {
        let mut st = AcpSessionStats::default();
        // 首条 used=0 占位帧只设窗口上限，不写 used=0
        st.apply_usage_update(protocol::AcpUsageUpdate { used: 0, size: 1_048_576 });
        assert!(st.to_stats_json().get("contextUsage").is_none());

        st.user_messages = 1;
        st.apply_usage_update(protocol::AcpUsageUpdate { used: 12174, size: 1_048_576 });
        st.apply_prompt_usage(&MessageUsage {
            input: 12095,
            output: 79,
            cache_read: 0,
            cache_write: 0,
            cost: None,
            cost_detail: None,
        });

        let v = st.to_stats_json();
        assert_eq!(v["contextUsage"]["tokens"], 12174);
        assert_eq!(v["contextUsage"]["contextWindow"], 1_048_576);
        assert!((v["contextUsage"]["percent"].as_f64().unwrap() - 1.161).abs() < 0.01);
        assert_eq!(v["tokens"]["input"], 12095);
        assert_eq!(v["tokens"]["output"], 79);
        assert_eq!(v["tokens"]["total"], 12174);
        assert_eq!(v["userMessages"], 1);
        assert_eq!(v["assistantMessages"], 1);
    }

    #[test]
    fn extracts_prompt_usage() {
        let prompt_result = json!({
            "stopReason": "end_turn",
            "usage": {
                "inputTokens": 12097,
                "outputTokens": 75,
                "cachedReadTokens": 100,
                "cachedWriteTokens": 20
            }
        });
        assert_eq!(
            extract_prompt_usage(&prompt_result),
            Some(MessageUsage {
                input: 12097,
                output: 75,
                cache_read: 100,
                cache_write: 20,
                cost: None,
                cost_detail: None,
            })
        );
        assert_eq!(
            extract_prompt_usage(&json!({ "stopReason": "end_turn" })),
            None
        );
    }
}
