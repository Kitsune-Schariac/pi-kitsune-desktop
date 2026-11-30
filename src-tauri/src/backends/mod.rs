//! Agent CLI 后端抽象层: 统一类型、能力声明、标准事件协议与静态分发运行时。
//!
//! 设计约束:
//! - 所有 CLI 协议差异封闭在各自子模块 (`backends/pi/`, `backends/claude/`, 后续 `acp/`)。
//! - 前端仅消费 `UnifiedEvent` (经 `agent_event` 频道) 与 `AgentCapabilities`。
//! - 采用 `enum AgentRuntime` 静态分发: 零额外 crate 依赖、零装箱开销、编译期穷尽校验。

pub mod acp;
pub mod catalog;
pub mod claude;
pub mod codex;
pub mod pi;
pub mod plan;
pub mod process;
pub mod prompt;

pub use plan::PlanSnapshot;
pub use prompt::{UserPromptKind, UserPromptRequest, UserPromptResponse};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 跨后端访问权限级别（供桥接 `consult`/`execute` 与群聊并行只读共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccessMode {
    ReadOnly,
    #[default]
    ReadWrite,
}

/// 统一后端启动扩展参数（零全局配置污染注入、只读硬约束、临时线程与动态工具扩展位）。
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    pub access_mode: AccessMode,
    /// 是否临时无历史落盘（`consult` Worker 默认 true）。
    pub ephemeral: bool,
    /// 是否将只读文件访问限制在 `cwd` 目录内（Pi 扩展与 Claude `--restricted`）。
    pub confine_to_cwd: bool,
    /// 本地 Bridge 控制面 URL (`http://127.0.0.1:<port>`)。
    pub bridge_url: Option<String>,
    /// 该子进程独占的高熵 CSPRNG Bearer Token（仅走环境变量，绝不落盘）。
    pub instance_token: Option<String>,
    /// Claude Worker 单进程费用上限（可选）。
    pub claude_max_budget_usd: Option<f64>,
    /// Stage 3：Claude 无密钥临时 `--mcp-config` 路径。
    pub claude_mcp_config_path: Option<String>,
    /// Stage 3：Claude `--allowedTools` 参数（如 `mcp__kitsune_bridge__*`）。
    pub claude_allowed_tools: Option<String>,
    /// Stage 3：Claude `--append-system-prompt-file` 路径。
    pub claude_append_system_prompt_file: Option<String>,
    /// Stage 3：Codex `developerInstructions`。
    pub codex_developer_instructions: Option<String>,
    /// Stage 3：Codex `thread/start` `dynamicTools` 列表。
    pub codex_dynamic_tools: Option<Vec<Value>>,
    /// Stage 3：Codex 额外 `-c` 配置覆写（如恢复会话 stdio MCP 或只读清空 `mcp_servers={}`）。
    pub codex_extra_config_args: Vec<String>,
    /// Stage 3：ACP `session/new` & `session/load` 的 `mcpServers` 列表。
    pub acp_mcp_servers: Vec<Value>,
    /// Stage 3：ACP 开启 `auto_allow_tools` 时自动放行 `mcp_kitsune_bridge_*` 权限请求。
    pub acp_auto_allow_bridge_mcp: bool,
}

/// 支持的 Agent CLI 标识 (跨 Rust / TS 契约统一小写字符串)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Pi,
    Claude,
    Agy,
    Codex,
}

impl AgentKind {
    pub fn pi_default() -> Self {
        Self::Pi
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pi => "Pi",
            Self::Claude => "Claude Code",
            Self::Agy => "Antigravity",
            Self::Codex => "Codex",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Pi => "PI",
            Self::Claude => "CC",
            Self::Agy => "AGY",
            Self::Codex => "CDX",
        }
    }

    pub fn capabilities(self) -> AgentCapabilities {
        match self {
            Self::Pi => AgentCapabilities {
                steer: true,
                follow_up: true,
                hot_model_switch: true,
                thinking_level: true,
                permission_modes: Vec::new(),
                extension_ui: true,
                tool_approval: false,
                remote_commands: true,
                session_rename: true,
                fleet_view: true,
                models_editor: true,
                structured_plan: true,
                guided_prompt: true,
            },
            Self::Claude => AgentCapabilities {
                steer: false,
                follow_up: false,
                hot_model_switch: true,
                thinking_level: true,
                permission_modes: claude::CLAUDE_PERMISSION_MODES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                extension_ui: false,
                tool_approval: true,
                remote_commands: false,
                session_rename: false,
                fleet_view: false,
                models_editor: false,
                structured_plan: true,
                guided_prompt: true,
            },
            Self::Agy => AgentCapabilities {
                steer: false,
                follow_up: false,
                hot_model_switch: true,
                thinking_level: true,
                permission_modes: acp::protocol::ACP_PERMISSION_MODES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                extension_ui: false,
                tool_approval: true,
                remote_commands: false,
                session_rename: false,
                fleet_view: false,
                models_editor: false,
                structured_plan: true,
                guided_prompt: true,
            },
            Self::Codex => AgentCapabilities {
                steer: true,
                follow_up: false,
                hot_model_switch: true,
                thinking_level: true,
                permission_modes: codex::protocol::CODEX_PERMISSION_MODES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect(),
                extension_ui: false,
                tool_approval: true,
                remote_commands: false,
                session_rename: true,
                fleet_view: false,
                models_editor: false,
                structured_plan: true,
                guided_prompt: true,
            },
        }
    }
}

/// 单个 Agent 后端的能力声明: 前端按此条件渲染专属控件, 不支持的优雅隐藏/降级。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {
    pub steer: bool,
    pub follow_up: bool,
    pub hot_model_switch: bool,
    pub thinking_level: bool,
    pub permission_modes: Vec<String>,
    pub extension_ui: bool,
    pub tool_approval: bool,
    pub remote_commands: bool,
    pub session_rename: bool,
    pub fleet_view: bool,
    pub models_editor: bool,
    pub structured_plan: bool,
    pub guided_prompt: bool,
}

/// 前端展示的 Agent 运行时描述 (新建会话选择菜单 / 运行时状态)。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDescriptor {
    pub kind: AgentKind,
    pub label: String,
    pub badge: String,
    pub installed: bool,
    pub version: Option<String>,
    pub implemented: bool,
    pub available: bool,
    pub reason: Option<String>,
    pub capabilities: AgentCapabilities,
}

/// 内容块类型 (用于区分正文 / 思考 / 工具调用参数生成阶段)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentBlockKind {
    Text,
    Thinking,
    ToolCall,
}

/// 费用分项明细 (input / output / cacheRead / cacheWrite / total)。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostBreakdown {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub total: f64,
}

/// 单条 assistant 消息结算后的用量。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cost: Option<f64>,
    #[serde(default)]
    pub cost_detail: Option<CostBreakdown>,
}

/// 通知级别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyLevel {
    Info,
    Warning,
    Error,
}

/// 权限审批候选项 (供 Claude `permission_suggestions` 与 ACP `options` 共用)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    pub kind: String,
}

/// 委派审批/提问的来源追踪元数据（仅由桥接可写委派或群聊单点可写填充，主会话单聊为 `None`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DelegatedOrigin {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session_id: Option<String>,
    pub target_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_id: Option<String>,
    pub route_label: String,
}

/// 统一工具权限审批请求 (Claude `can_use_tool` / ACP `session/request_permission` 共用)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequestPayload {
    pub id: String,
    pub tool_name: String,
    pub tool_call_id: Option<String>,
    pub description: Option<String>,
    pub input: Value,
    pub options: Vec<PermissionOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<DelegatedOrigin>,
}

/// Rust → 前端统一事件协议 (通过 `agent_event` 通道推送 `{ sessionId, event }`)。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UnifiedEvent {
    TurnStart,
    #[serde(rename_all = "camelCase")]
    AssistantStart {
        message_id: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ContentBlockStart {
        block: ContentBlockKind,
    },
    TextDelta {
        delta: String,
    },
    ThinkingDelta {
        delta: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolCallDelta {
        has_delta: bool,
    },
    LiveUsage {
        input: u64,
        output: u64,
    },
    #[serde(rename_all = "camelCase")]
    AssistantEnd {
        usage: Option<MessageUsage>,
        stop_reason: Option<String>,
        error_message: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    ToolStart {
        tool_call_id: String,
        tool_name: String,
        args: Value,
    },
    #[serde(rename_all = "camelCase")]
    ToolUpdate {
        tool_call_id: String,
        partial_result: Value,
    },
    #[serde(rename_all = "camelCase")]
    ToolEnd {
        tool_call_id: String,
        is_error: bool,
        result: Value,
    },
    #[serde(rename_all = "camelCase")]
    RetryStart {
        attempt: u64,
        max_attempts: u64,
        error_message: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    RetryEnd {
        success: bool,
        attempt: u64,
        final_error: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    QueueUpdate {
        steering: Vec<String>,
        follow_up: Vec<String>,
    },
    UiRequest {
        request: Value,
    },
    UserPrompt {
        request: UserPromptRequest,
    },
    PlanUpdate {
        plan: PlanSnapshot,
    },
    PermissionRequest {
        request: PermissionRequestPayload,
    },
    #[serde(rename_all = "camelCase")]
    SessionMeta {
        session_path: Option<String>,
        remote_session_id: Option<String>,
        model: Option<String>,
        permission_mode: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Notice {
        id: Option<String>,
        notify_type: NotifyLevel,
        message: String,
        from_extension: bool,
    },
    TurnSettled,
    #[serde(rename_all = "camelCase")]
    ProcessExit {
        agent_kind: AgentKind,
        message: String,
    },
}

/// 活跃会话后端的静态分发容器。
pub enum AgentRuntime {
    Pi(pi::PiBackend),
    Claude(claude::ClaudeBackend),
    Acp(acp::AcpBackend),
    Codex(codex::CodexBackend),
}

impl AgentRuntime {
    pub fn kind(&self) -> AgentKind {
        match self {
            Self::Pi(_) => AgentKind::Pi,
            Self::Claude(_) => AgentKind::Claude,
            Self::Acp(_) => AgentKind::Agy,
            Self::Codex(_) => AgentKind::Codex,
        }
    }

    pub fn capabilities(&self) -> AgentCapabilities {
        self.kind().capabilities()
    }

    pub fn codex_thread_id(&self) -> Option<&str> {
        match self {
            Self::Codex(rt) => Some(rt.thread_id()),
            _ => None,
        }
    }

    pub async fn send_prompt(
        &mut self,
        message: String,
        images: Option<Vec<Value>>,
    ) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.send_prompt(message, images).await,
            Self::Claude(rt) => rt.send_prompt(message, images).await,
            Self::Acp(rt) => rt.send_prompt(message, images).await,
            Self::Codex(rt) => rt.send_prompt(message, images).await,
        }
    }

    pub async fn abort(&mut self) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.abort().await,
            Self::Claude(rt) => rt.abort().await,
            Self::Acp(rt) => rt.abort().await,
            Self::Codex(rt) => rt.abort().await,
        }
    }

    pub async fn steer(&mut self, message: String, images: Option<Vec<Value>>) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.steer(message, images).await,
            Self::Codex(rt) => rt.steer(message, images).await,
            Self::Claude(_) => Err("Claude Code 不支持运行中 steer 插话".into()),
            Self::Acp(_) => Err("ACP Agent 不支持运行中 steer 插话".into()),
        }
    }

    pub async fn follow_up(
        &mut self,
        message: String,
        images: Option<Vec<Value>>,
    ) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.follow_up(message, images).await,
            Self::Claude(_) => Err("Claude Code 不支持 followUp 队列".into()),
            Self::Acp(_) => Err("ACP Agent 不支持 followUp 队列".into()),
            Self::Codex(_) => Err("Codex 不支持 followUp 队列，请使用运行中 steer 插话".into()),
        }
    }

    pub async fn get_state(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.get_state().await,
            Self::Claude(rt) => rt.get_state().await,
            Self::Acp(rt) => rt.get_state().await,
            Self::Codex(rt) => rt.get_state().await,
        }
    }

    pub async fn get_available_models(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.get_available_models().await,
            Self::Claude(rt) => rt.get_available_models().await,
            Self::Acp(rt) => rt.get_available_models().await,
            Self::Codex(rt) => rt.get_available_models().await,
        }
    }

    pub async fn set_model(&mut self, provider: String, model_id: String) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.set_model(provider, model_id).await,
            Self::Claude(rt) => rt.set_model(provider, model_id).await,
            Self::Acp(rt) => rt.set_model(provider, model_id).await,
            Self::Codex(rt) => rt.set_model(provider, model_id).await,
        }
    }

    pub async fn cycle_model(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.cycle_model().await,
            Self::Claude(_) | Self::Acp(_) | Self::Codex(_) => {
                Err("当前 Agent 不支持快捷循环模型".into())
            }
        }
    }

    pub async fn set_thinking_level(&mut self, level: String) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.set_thinking_level(level).await,
            Self::Claude(rt) => rt.set_thinking_level(level).await,
            Self::Acp(rt) => rt.set_thinking_level(level).await,
            Self::Codex(rt) => rt.set_thinking_level(level).await,
        }
    }

    pub async fn cycle_thinking_level(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.cycle_thinking_level().await,
            Self::Claude(rt) => rt.cycle_thinking_level().await,
            Self::Acp(rt) => rt.cycle_thinking_level().await,
            Self::Codex(rt) => rt.cycle_thinking_level().await,
        }
    }

    pub async fn get_available_thinking_levels(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.get_available_thinking_levels().await,
            Self::Claude(rt) => rt.get_available_thinking_levels().await,
            Self::Acp(rt) => rt.get_available_thinking_levels().await,
            Self::Codex(rt) => rt.get_available_thinking_levels().await,
        }
    }

    pub async fn get_entries(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.get_entries().await,
            Self::Claude(rt) => rt.get_entries().await,
            Self::Acp(rt) => rt.get_entries().await,
            Self::Codex(rt) => rt.get_entries().await,
        }
    }

    pub async fn get_session_stats(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.get_session_stats().await,
            Self::Claude(rt) => rt.get_session_stats().await,
            Self::Acp(rt) => rt.get_session_stats().await,
            Self::Codex(rt) => rt.get_session_stats().await,
        }
    }

    pub async fn set_session_name(&mut self, name: String) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.set_session_name(name).await,
            Self::Codex(rt) => rt.set_session_name(name).await,
            Self::Claude(_) | Self::Acp(_) => Err("当前 Agent 暂不支持会话重命名".into()),
        }
    }

    pub async fn send_extension_ui_response(
        &mut self,
        id: String,
        payload: Value,
    ) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.send_extension_ui_response(id, payload).await,
            Self::Claude(_) | Self::Acp(_) | Self::Codex(_) => {
                Err("当前 Agent 不使用 PI 扩展 UI 协议".into())
            }
        }
    }

    pub async fn respond_permission(
        &mut self,
        request_id: String,
        allow: bool,
        reason: Option<String>,
        option_id: Option<String>,
    ) -> Result<(), String> {
        match self {
            Self::Pi(_) => Err("Pi 使用扩展 UI 引导回复协议".into()),
            Self::Claude(rt) => {
                rt.respond_permission(request_id, allow, reason, option_id)
                    .await
            }
            Self::Acp(rt) => rt.respond_permission(request_id, allow, option_id).await,
            Self::Codex(rt) => rt.respond_permission(request_id, allow, option_id).await,
        }
    }

    /// 跨 Agent 统一提问引导回复通道: 将前端 `UserPromptResponse` 路由回对应后端私有协议。
    pub async fn respond_user_prompt(
        &mut self,
        request_id: String,
        response: UserPromptResponse,
    ) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.respond_user_prompt(request_id, response).await,
            Self::Claude(rt) => rt.respond_user_prompt(request_id, response).await,
            Self::Acp(rt) => rt.respond_user_prompt(request_id, response).await,
            Self::Codex(rt) => rt.respond_user_prompt(request_id, response).await,
        }
    }

    pub async fn set_permission_mode(&mut self, mode: String) -> Result<Value, String> {
        match self {
            Self::Pi(_) => Err("当前 Agent 不支持权限模式切换".into()),
            Self::Claude(rt) => rt.set_permission_mode(mode).await,
            Self::Acp(rt) => rt.set_permission_mode(mode).await,
            Self::Codex(rt) => rt.set_permission_mode(mode).await,
        }
    }

    pub async fn get_commands(&mut self) -> Result<Value, String> {
        match self {
            Self::Pi(rt) => rt.get_commands().await,
            Self::Claude(_) | Self::Acp(_) | Self::Codex(_) => {
                Ok(serde_json::json!({ "commands": [] }))
            }
        }
    }

    pub async fn stop(&mut self) -> Result<(), String> {
        match self {
            Self::Pi(rt) => rt.stop().await,
            Self::Claude(rt) => rt.stop().await,
            Self::Acp(rt) => rt.stop().await,
            Self::Codex(rt) => rt.stop().await,
        }
    }

    /// 当前主会话是否处于只读/规划模式（用于判断是否需要获取工作区写租约）。
    pub async fn is_read_only_mode(&self) -> bool {
        match self {
            Self::Pi(_) => false,
            Self::Claude(rt) => rt.current_permission_mode().await == "plan",
            Self::Acp(rt) => rt.current_permission_mode().await.as_deref() == Some("plan"),
            Self::Codex(rt) => rt.current_permission_mode().await == "read-only",
        }
    }

    /// 供群聊编排器逐轮动态切换只读/可写约束（Pi 由控制扩展经策略端点自动切换，此处主要覆盖 Claude/Codex/Agy）。
    pub async fn apply_turn_readonly(
        &mut self,
        readonly: bool,
        restore_mode: Option<&str>,
    ) -> Result<(), String> {
        match self {
            Self::Pi(_) => Ok(()),
            Self::Claude(rt) => rt.apply_readonly_deny(readonly).await,
            Self::Codex(rt) => {
                rt.set_readonly_override(readonly).await;
                Ok(())
            }
            Self::Acp(rt) => {
                let target = if readonly {
                    "plan".to_string()
                } else {
                    restore_mode
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            crate::agents_config::load_agents_config().agy_default_permission_mode
                        })
                };
                let _ = rt.set_permission_mode(target).await?;
                Ok(())
            }
        }
    }
}

/// 并发探测本机已注册 Agent CLI 的安装与可用状态 (支持 `~/.pi-kitsune/agents.json` 路径覆盖)。
#[tauri::command]
pub async fn list_available_agents() -> Result<Vec<AgentDescriptor>, String> {
    let cfg = crate::agents_config::load_agents_config();
    let pi_prog = cfg.program_for(AgentKind::Pi).to_string();
    let claude_prog = cfg.program_for(AgentKind::Claude).to_string();
    let agy_prog = cfg.program_for(AgentKind::Agy).to_string();
    let codex_prog = cfg.program_for(AgentKind::Codex).to_string();

    let (pi_ver, claude_ver, agy_ver, codex_ver) = tokio::join!(
        process::probe_cli_version(&pi_prog, &["--version"], 4),
        process::probe_cli_version(&claude_prog, &["--version"], 4),
        process::probe_cli_version(&agy_prog, &["--version"], 4),
        process::probe_cli_version(&codex_prog, &["--version"], 4),
    );

    let build = |kind: AgentKind, version: Option<String>, implemented: bool, cmd_name: &str| {
        let installed = version.is_some();
        let available = installed && implemented;
        let reason = if !implemented {
            Some("即将支持".to_string())
        } else if !installed {
            Some(format!("未检测到 {cmd_name}，可在设置 → Agent 运行时配置路径"))
        } else {
            None
        };
        AgentDescriptor {
            kind,
            label: kind.label().to_string(),
            badge: kind.badge().to_string(),
            installed,
            version,
            implemented,
            available,
            reason,
            capabilities: kind.capabilities(),
        }
    };

    Ok(vec![
        build(AgentKind::Pi, pi_ver, true, &pi_prog),
        build(AgentKind::Claude, claude_ver, true, &claude_prog),
        build(AgentKind::Agy, agy_ver, true, &agy_prog),
        build(AgentKind::Codex, codex_ver, true, &codex_prog),
    ])
}
