//! 跨后端模型目录聚合与缓存 (`list_agent_models`):
//! - 零全局 CLI 配置污染：只在只读模式下读取各 CLI 既有本地配置/缓存，并将运行期探测到的权威模型列表
//!   原子缓存至 `~/.pi-kitsune/model-catalog-cache.json`，供建群弹窗 / 成员芯片 / 桥接面板毫秒级下拉选择；
//! - 支持 `force_refresh = true` 显式探测刷新（Pi 跑 `--no-extensions --list-models`，其余三端走一次性临时握手并立即停机）。

use crate::agents_config::load_agents_config;
use crate::backends::acp::{protocol::ACP_PERMISSION_MODES, AcpBackend, AcpLaunchSpec};
use crate::backends::claude::{self, ClaudeBackend, CLAUDE_PERMISSION_MODES};
use crate::backends::codex::{protocol::CODEX_PERMISSION_MODES, CodexBackend};
use crate::backends::process::build_cli_command;
use crate::backends::{AccessMode, AgentKind, SpawnOptions};
use crate::runtime::event_hub::AgentEventHub;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const PI_REASONING_LEVELS: &[&str] = &["off", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelOption {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub thinking_levels: Vec<String>,
    #[serde(default)]
    pub default_thinking: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelCatalog {
    pub agent_kind: AgentKind,
    pub models: Vec<AgentModelOption>,
    pub default_provider: Option<String>,
    pub default_model: Option<String>,
    pub default_thinking: Option<String>,
    pub permission_modes: Vec<String>,
    pub default_permission_mode: Option<String>,
    /// 数据来源: `"live"` | `"config"` | `"cache"` | `"builtin"` | `"empty"`
    pub source: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogCacheEntry {
    models: Vec<AgentModelOption>,
    updated_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogCacheFile {
    #[serde(default)]
    entries: HashMap<AgentKind, CatalogCacheEntry>,
}

fn cache_file_path() -> Option<PathBuf> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    Some(
        PathBuf::from(home)
            .join(".pi-kitsune")
            .join("model-catalog-cache.json"),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn memory_cache() -> &'static RwLock<CatalogCacheFile> {
    static CACHE: OnceLock<RwLock<CatalogCacheFile>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let loaded = cache_file_path()
            .and_then(|p| load_cache_from_path(&p).ok())
            .unwrap_or_default();
        RwLock::new(loaded)
    })
}

fn load_cache_from_path(path: &Path) -> Result<CatalogCacheFile, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

fn save_cache_to_path(path: &Path, data: &CatalogCacheFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// 由各后端实时握手成功后上报权威模型目录（内存 + 原子磁盘缓存）。
pub fn record_live_models(kind: AgentKind, models: Vec<AgentModelOption>) {
    if models.is_empty() {
        return;
    }
    let snapshot = {
        let mut guard = memory_cache().write().unwrap_or_else(|e| e.into_inner());
        guard.entries.insert(
            kind,
            CatalogCacheEntry {
                models,
                updated_at: now_ms(),
            },
        );
        guard.clone()
    };
    if let Some(path) = cache_file_path() {
        let _ = save_cache_to_path(&path, &snapshot);
    }
}

fn cached_live_models(kind: AgentKind) -> Vec<AgentModelOption> {
    let guard = memory_cache().read().unwrap_or_else(|e| e.into_inner());
    guard
        .entries
        .get(&kind)
        .map(|e| e.models.clone())
        .unwrap_or_default()
}

// --- Pi 静态解析 (~/.pi/agent/models.json + settings.json + `pi --list-models`) ---

fn read_pi_defaults(agent_dir: &Path) -> (Option<String>, Option<String>, Option<String>) {
    let path = agent_dir.join("settings.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (None, None, None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return (None, None, None);
    };
    let get_str = |k: &str| {
        val.get(k)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    (
        get_str("defaultProvider"),
        get_str("defaultModel"),
        get_str("defaultThinkingLevel"),
    )
}

pub(crate) fn parse_pi_models_json(
    raw: &Value,
    default_provider: Option<&str>,
    default_model: Option<&str>,
) -> Vec<AgentModelOption> {
    let Some(providers) = raw.get("providers").and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    let reasoning_levels: Vec<String> = PI_REASONING_LEVELS.iter().map(|s| (*s).into()).collect();
    let mut out = Vec::new();
    for (pid, pval) in providers {
        let Some(arr) = pval.get("models").and_then(|v| v.as_array()) else {
            continue;
        };
        for m in arr {
            let Some(id) = m
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = m
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id)
                .to_string();
            let supports_reasoning = m
                .get("reasoning")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let thinking_levels = if supports_reasoning {
                reasoning_levels.clone()
            } else {
                vec!["off".into()]
            };
            let is_default = default_provider == Some(pid.as_str()) && default_model == Some(id);
            out.push(AgentModelOption {
                id: id.to_string(),
                name,
                provider: Some(pid.clone()),
                thinking_levels,
                default_thinking: None,
                is_default,
            });
        }
    }
    out
}

pub(crate) fn parse_pi_list_models_table(
    output: &str,
    default_provider: Option<&str>,
    default_model: Option<&str>,
) -> Vec<AgentModelOption> {
    let reasoning_levels: Vec<String> = PI_REASONING_LEVELS.iter().map(|s| (*s).into()).collect();
    let mut out = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("provider")
            || trimmed.starts_with("---")
            || trimmed.starts_with("No models")
        {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() < 2 {
            continue;
        }
        let provider = cols[0];
        let id = cols[1];
        let supports_reasoning = cols.get(4).map(|s| *s != "no").unwrap_or(true);
        let thinking_levels = if supports_reasoning {
            reasoning_levels.clone()
        } else {
            vec!["off".into()]
        };
        let is_default = default_provider == Some(provider) && default_model == Some(id);
        out.push(AgentModelOption {
            id: id.to_string(),
            name: id.to_string(),
            provider: Some(provider.to_string()),
            thinking_levels,
            default_thinking: None,
            is_default,
        });
    }
    out
}

async fn probe_pi_cli_models(
    default_provider: Option<&str>,
    default_model: Option<&str>,
) -> Vec<AgentModelOption> {
    let cfg = load_agents_config();
    let program = cfg.program_for(AgentKind::Pi);
    let mut cmd = build_cli_command(program, &["--no-extensions", "--list-models"]);
    let res = tokio::time::timeout(Duration::from_secs(6), cmd.output()).await;
    let Ok(Ok(out)) = res else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_pi_list_models_table(&text, default_provider, default_model)
}

fn merge_models_dedup(primary: Vec<AgentModelOption>, extra: Vec<AgentModelOption>) -> Vec<AgentModelOption> {
    let mut seen: HashSet<(Option<String>, String)> = HashSet::new();
    let mut out = Vec::with_capacity(primary.len() + extra.len());
    for item in primary.into_iter().chain(extra.into_iter()) {
        let key = (item.provider.clone(), item.id.clone());
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

// --- Codex 本地缓存解析 (~/.codex/models_cache.json + config.toml) ---

fn codex_home_dir() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("CODEX_HOME") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()?;
    Some(PathBuf::from(home).join(".codex"))
}

pub(crate) fn parse_codex_config_toml_defaults(text: &str) -> (Option<String>, Option<String>) {
    let mut model = None;
    let mut effort = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // 只读顶层键，进入 [section] 后停止
        if trimmed.starts_with('[') {
            break;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .trim();
        if val.is_empty() {
            continue;
        }
        if key == "model" {
            model = Some(val.to_string());
        } else if key == "model_reasoning_effort" {
            effort = Some(val.to_string());
        }
    }
    (model, effort)
}

pub(crate) fn parse_codex_models_cache(
    raw: &Value,
    default_model: Option<&str>,
) -> Vec<AgentModelOption> {
    let Some(arr) = raw.get("models").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let has_listed = arr
        .iter()
        .any(|m| m.get("visibility").and_then(|v| v.as_str()) == Some("list"));

    let mut out = Vec::new();
    for m in arr {
        if has_listed && m.get("visibility").and_then(|v| v.as_str()) != Some("list") {
            continue;
        }
        let Some(id) = m
            .get("slug")
            .or_else(|| m.get("id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = m
            .get("display_name")
            .or_else(|| m.get("displayName"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let thinking_levels: Vec<String> = m
            .get("supported_reasoning_levels")
            .and_then(|v| v.as_array())
            .map(|levels| {
                levels
                    .iter()
                    .filter_map(|item| {
                        item.get("effort")
                            .and_then(|e| e.as_str())
                            .or_else(|| item.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let default_thinking = m
            .get("default_reasoning_level")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let is_default = default_model == Some(id);
        out.push(AgentModelOption {
            id: id.to_string(),
            name,
            provider: Some("openai".into()),
            thinking_levels,
            default_thinking,
            is_default,
        });
    }
    out
}

// --- Claude 本地设置读取 (~/.claude/settings.json) ---

fn read_claude_defaults() -> (Option<String>, Option<String>) {
    let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) else {
        return (None, None);
    };
    let path = PathBuf::from(home).join(".claude").join("settings.json");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (None, None);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return (None, None);
    };
    let model = val
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let effort = val
        .get("effortLevel")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    (model, effort)
}

// --- 显式刷新探测（仅在 force_refresh = true 时触发，用完立即停机） ---

async fn probe_live_catalog(kind: AgentKind) -> Result<(), String> {
    let cfg = load_agents_config();
    let cwd = std::env::current_dir()
        .unwrap_or_else(|_| std::env::temp_dir())
        .to_string_lossy()
        .to_string();
    let hub = Arc::new(AgentEventHub::new_headless());
    let sink = hub.sink(format!("probe_{:?}_{}", kind, now_ms()));
    let opts = SpawnOptions {
        access_mode: AccessMode::ReadOnly,
        ephemeral: true,
        confine_to_cwd: true,
        ..Default::default()
    };

    match kind {
        AgentKind::Claude => {
            let mut rt = ClaudeBackend::spawn(
                sink,
                cwd,
                None,
                Some("dontAsk".into()),
                None,
                None,
                cfg.claude_path.clone(),
                opts,
            )
            .await?;
            let _ = rt.stop().await;
            Ok(())
        }
        AgentKind::Codex => {
            let mut rt = CodexBackend::spawn(
                sink,
                cwd,
                None,
                Some("read-only".into()),
                None,
                cfg.codex_path.clone(),
                opts,
                None,
            )
            .await?;
            let _ = rt.stop().await;
            Ok(())
        }
        AgentKind::Agy => {
            let mut rt = AcpBackend::spawn(
                sink,
                cwd,
                AcpLaunchSpec::agy(cfg.agy_path.clone()),
                None,
                opts,
            )
            .await?;
            let _ = rt.stop().await;
            Ok(())
        }
        AgentKind::Pi => Ok(()),
    }
}

/// 按后端类型返回可选模型目录、默认模型、支持思考档位与权限模式枚举。
#[tauri::command]
pub async fn list_agent_models(
    agent_kind: AgentKind,
    force_refresh: Option<bool>,
) -> Result<AgentModelCatalog, String> {
    let refresh = force_refresh.unwrap_or(false);
    let agents_cfg = load_agents_config();

    match agent_kind {
        AgentKind::Pi => {
            let (default_provider, default_model, default_thinking) = crate::session_fs::agent_dir()
                .map(|d| read_pi_defaults(&d))
                .unwrap_or((None, None, None));

            let mut config_models = Vec::new();
            if let Ok(dir) = crate::session_fs::agent_dir() {
                let path = dir.join("models.json");
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if let Ok(raw) = serde_json::from_str::<Value>(&text) {
                        config_models = parse_pi_models_json(
                            &raw,
                            default_provider.as_deref(),
                            default_model.as_deref(),
                        );
                    }
                }
            }

            let mut source = if !config_models.is_empty() {
                "config"
            } else {
                "empty"
            };

            let mut models = merge_models_dedup(config_models, cached_live_models(AgentKind::Pi));
            if refresh || models.is_empty() {
                let probed = probe_pi_cli_models(
                    default_provider.as_deref(),
                    default_model.as_deref(),
                )
                .await;
                if !probed.is_empty() {
                    record_live_models(AgentKind::Pi, probed.clone());
                    models = merge_models_dedup(models, probed);
                    source = "live";
                }
            } else if !cached_live_models(AgentKind::Pi).is_empty() && source == "empty" {
                source = "live";
            }

            // 标记默认项
            for m in &mut models {
                if default_provider.as_deref() == m.provider.as_deref()
                    && default_model.as_deref() == Some(m.id.as_str())
                {
                    m.is_default = true;
                }
            }

            Ok(AgentModelCatalog {
                agent_kind,
                models,
                default_provider,
                default_model,
                default_thinking,
                permission_modes: Vec::new(),
                default_permission_mode: None,
                source: source.into(),
            })
        }
        AgentKind::Codex => {
            let (default_model, default_thinking) = codex_home_dir()
                .and_then(|d| std::fs::read_to_string(d.join("config.toml")).ok())
                .map(|t| parse_codex_config_toml_defaults(&t))
                .unwrap_or((None, None));

            if refresh {
                let _ = probe_live_catalog(AgentKind::Codex).await;
            }

            let live = cached_live_models(AgentKind::Codex);
            let disk_cache = codex_home_dir()
                .and_then(|d| std::fs::read_to_string(d.join("models_cache.json")).ok())
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .map(|v| parse_codex_models_cache(&v, default_model.as_deref()))
                .unwrap_or_default();

            let (mut models, source) = if !live.is_empty() {
                (merge_models_dedup(live, disk_cache), "live")
            } else if !disk_cache.is_empty() {
                (disk_cache, "cache")
            } else {
                (Vec::new(), "empty")
            };

            if let Some(ref def) = default_model {
                for m in &mut models {
                    if m.id == *def {
                        m.is_default = true;
                    }
                }
            }

            Ok(AgentModelCatalog {
                agent_kind,
                models,
                default_provider: Some("openai".into()),
                default_model,
                default_thinking,
                permission_modes: CODEX_PERMISSION_MODES.iter().map(|s| (*s).into()).collect(),
                default_permission_mode: Some(agents_cfg.codex_default_permission_mode),
                source: source.into(),
            })
        }
        AgentKind::Claude => {
            let (default_model, default_thinking) = read_claude_defaults();
            if refresh {
                let _ = probe_live_catalog(AgentKind::Claude).await;
            }
            let live = cached_live_models(AgentKind::Claude);
            let (mut models, source) = if !live.is_empty() {
                (live, "live")
            } else {
                (claude::default_claude_models_for_catalog(), "builtin")
            };
            if let Some(ref def) = default_model {
                for m in &mut models {
                    if m.id == *def {
                        m.is_default = true;
                    }
                }
            }
            Ok(AgentModelCatalog {
                agent_kind,
                models,
                default_provider: Some("anthropic".into()),
                default_model,
                default_thinking,
                permission_modes: CLAUDE_PERMISSION_MODES.iter().map(|s| (*s).into()).collect(),
                default_permission_mode: Some(agents_cfg.claude_default_permission_mode),
                source: source.into(),
            })
        }
        AgentKind::Agy => {
            if refresh {
                probe_live_catalog(AgentKind::Agy).await?;
            }
            let live = cached_live_models(AgentKind::Agy);
            let source = if live.is_empty() { "empty" } else { "live" };
            let default_model = live.iter().find(|m| m.is_default).map(|m| m.id.clone());
            Ok(AgentModelCatalog {
                agent_kind,
                models: live,
                default_provider: Some("agy".into()),
                default_model,
                default_thinking: None,
                permission_modes: ACP_PERMISSION_MODES.iter().map(|s| (*s).into()).collect(),
                default_permission_mode: Some(agents_cfg.agy_default_permission_mode),
                source: source.into(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_pi_models_json_preserving_slash_in_model_ids() {
        let doc = json!({
            "providers": {
                "CMC-RES": {
                    "models": [
                        { "id": "deepseek/deepseek-v4.1-flash", "name": "DeepSeek V4.1 Flash", "reasoning": true }
                    ]
                },
                "deepseek": {
                    "models": [
                        { "id": "deepseek-chat", "reasoning": false }
                    ]
                }
            }
        });
        let list = parse_pi_models_json(
            &doc,
            Some("CMC-RES"),
            Some("deepseek/deepseek-v4.1-flash"),
        );
        assert_eq!(list.len(), 2);
        let first = list
            .iter()
            .find(|m| m.provider.as_deref() == Some("CMC-RES"))
            .unwrap();
        assert_eq!(first.id, "deepseek/deepseek-v4.1-flash");
        assert_eq!(first.name, "DeepSeek V4.1 Flash");
        assert!(first.is_default);
        assert!(first.thinking_levels.contains(&"max".to_string()));

        let second = list
            .iter()
            .find(|m| m.provider.as_deref() == Some("deepseek"))
            .unwrap();
        assert_eq!(second.thinking_levels, vec!["off"]);
        assert!(!second.is_default);
    }

    #[test]
    fn parses_pi_list_models_table_and_codex_cache() {
        let table = "provider        model                           context  max-out  thinking  images\n\
                     CMC-RES         deepseek/deepseek-v4.1-flash    1M       384K     yes       yes\n\
                     deepseek        deepseek-v4-flash               1M       384K     no        no\n";
        let pi = parse_pi_list_models_table(table, Some("CMC-RES"), Some("deepseek/deepseek-v4.1-flash"));
        assert_eq!(pi.len(), 2);
        assert_eq!(pi[0].provider.as_deref(), Some("CMC-RES"));
        assert_eq!(pi[0].id, "deepseek/deepseek-v4.1-flash");
        assert!(pi[0].is_default);
        assert_eq!(pi[1].thinking_levels, vec!["off"]);

        let codex_raw = json!({
            "models": [
                {
                    "slug": "gpt-6.2-sol",
                    "display_name": "GPT-6.2-Sol",
                    "default_reasoning_level": "medium",
                    "supported_reasoning_levels": [
                        { "effort": "low" },
                        { "effort": "medium" },
                        { "effort": "high" }
                    ],
                    "visibility": "list"
                },
                {
                    "slug": "hidden-internal",
                    "display_name": "Hidden",
                    "visibility": "hide"
                }
            ]
        });
        let codex = parse_codex_models_cache(&codex_raw, Some("gpt-6.2-sol"));
        assert_eq!(codex.len(), 1);
        assert_eq!(codex[0].id, "gpt-6.2-sol");
        assert_eq!(codex[0].name, "GPT-6.2-Sol");
        assert_eq!(codex[0].thinking_levels, vec!["low", "medium", "high"]);
        assert_eq!(codex[0].default_thinking.as_deref(), Some("medium"));
        assert!(codex[0].is_default);
    }

    #[test]
    fn parses_codex_config_toml_top_level_only() {
        let toml = "model = \"gpt-6.2-sol\"\nmodel_reasoning_effort = 'high' # comment\n[profiles.fast]\nmodel = \"other\"\n";
        let (m, e) = parse_codex_config_toml_defaults(toml);
        assert_eq!(m.as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(e.as_deref(), Some("high"));
    }

    #[test]
    fn catalog_cache_disk_roundtrip() {
        let dir = std::env::temp_dir().join(format!("kitsune-catalog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("model-catalog-cache.json");
        let mut file = CatalogCacheFile::default();
        file.entries.insert(
            AgentKind::Agy,
            CatalogCacheEntry {
                models: vec![AgentModelOption {
                    id: "gemini-4-neon".into(),
                    name: "Gemini 4 Neon".into(),
                    provider: Some("agy".into()),
                    thinking_levels: vec!["low".into(), "high".into()],
                    default_thinking: Some("high".into()),
                    is_default: true,
                }],
                updated_at: 123,
            },
        );
        save_cache_to_path(&path, &file).unwrap();
        let loaded = load_cache_from_path(&path).unwrap();
        assert_eq!(loaded.entries[&AgentKind::Agy].models.len(), 1);
        assert_eq!(loaded.entries[&AgentKind::Agy].models[0].id, "gemini-4-neon");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
