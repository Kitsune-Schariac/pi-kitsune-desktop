//! 跨 Agent 桥接全局配置 (`~/.pi-kitsune/bridge-config.json`):
//! - 原子写（同目录 `.tmp` + `rename`），缺失或损坏安全回退默认配置；
//! - 默认 `enabled = false`、`allowExecute = false`、`maxDepth = 1`，严格最小权限。

use crate::backends::AgentKind;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgePartnerConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub role_description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeConfig {
    #[serde(default)]
    pub enabled: bool,
    /// Stage 5 显式可写委派开关（Stage 3 默认 false 且服务端强制拦截）
    #[serde(default)]
    pub allow_execute: bool,
    #[serde(default = "default_max_depth")]
    pub max_depth: u8,
    #[serde(default = "default_max_calls_per_turn")]
    pub max_calls_per_turn: u32,
    #[serde(default = "default_max_concurrent_targets")]
    pub max_concurrent_targets: usize,
    #[serde(default = "default_timeout_sec")]
    pub default_timeout_sec: u64,
    #[serde(default = "default_inactivity_timeout_sec")]
    pub default_inactivity_timeout_sec: u64,
    #[serde(default = "default_max_auto_wake_turns")]
    pub max_auto_wake_turns: u32,
    #[serde(default)]
    pub allow_agent_worktree_merge: bool,
    #[serde(default = "default_claude_budget")]
    pub claude_worker_max_budget_usd: f64,
    #[serde(default = "default_partners")]
    pub partners: HashMap<String, BridgePartnerConfig>,
}

fn default_true() -> bool {
    true
}
fn default_max_depth() -> u8 {
    1
}
fn default_max_calls_per_turn() -> u32 {
    4
}
fn default_max_concurrent_targets() -> usize {
    3
}
fn default_timeout_sec() -> u64 {
    180
}
fn default_inactivity_timeout_sec() -> u64 {
    600
}
fn default_max_auto_wake_turns() -> u32 {
    8
}
fn default_claude_budget() -> f64 {
    0.5
}

fn default_partners() -> HashMap<String, BridgePartnerConfig> {
    let mut map = HashMap::new();
    map.insert(
        "codex".into(),
        BridgePartnerConfig {
            enabled: true,
            default_model: None,
            role_description: "严格代码审查、边界条件与单测核查".into(),
        },
    );
    map.insert(
        "claude".into(),
        BridgePartnerConfig {
            enabled: true,
            default_model: None,
            role_description: "架构设计评审、重构建议与复杂逻辑推演".into(),
        },
    );
    map.insert(
        "agy".into(),
        BridgePartnerConfig {
            enabled: true,
            default_model: None,
            role_description: "广域代码检索、方案对比与多视角分析".into(),
        },
    );
    map.insert(
        "pi".into(),
        BridgePartnerConfig {
            enabled: true,
            default_model: None,
            role_description: "轻量化代码分析与工具链核对".into(),
        },
    );
    map
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            allow_execute: false,
            max_depth: default_max_depth(),
            max_calls_per_turn: default_max_calls_per_turn(),
            max_concurrent_targets: default_max_concurrent_targets(),
            default_timeout_sec: default_timeout_sec(),
            default_inactivity_timeout_sec: default_inactivity_timeout_sec(),
            max_auto_wake_turns: default_max_auto_wake_turns(),
            allow_agent_worktree_merge: false,
            claude_worker_max_budget_usd: default_claude_budget(),
            partners: default_partners(),
        }
    }
}

impl BridgeConfig {
    pub fn normalize(mut self) -> Self {
        self.max_depth = self.max_depth.clamp(1, 2);
        self.max_calls_per_turn = self.max_calls_per_turn.clamp(1, 20);
        self.max_concurrent_targets = self.max_concurrent_targets.clamp(1, 4);
        self.default_timeout_sec = self.default_timeout_sec.clamp(30, 600);
        self.default_inactivity_timeout_sec = self.default_inactivity_timeout_sec.clamp(120, 3600);
        self.max_auto_wake_turns = self.max_auto_wake_turns.clamp(1, 50);
        if !self.claude_worker_max_budget_usd.is_finite()
            || self.claude_worker_max_budget_usd <= 0.0
        {
            self.claude_worker_max_budget_usd = default_claude_budget();
        } else {
            self.claude_worker_max_budget_usd = self.claude_worker_max_budget_usd.clamp(0.05, 20.0);
        }
        let defaults = default_partners();
        for (k, def) in defaults {
            let entry = self.partners.entry(k).or_insert(def);
            entry.default_model = entry
                .default_model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            entry.role_description = entry.role_description.trim().to_string();
        }
        self
    }

    pub fn partner_for(&self, kind: AgentKind) -> BridgePartnerConfig {
        let key = agent_kind_key(kind);
        self.partners
            .get(key)
            .cloned()
            .unwrap_or_else(|| default_partners().remove(key).unwrap_or(BridgePartnerConfig {
                enabled: true,
                default_model: None,
                role_description: String::new(),
            }))
    }
}

pub fn agent_kind_key(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Pi => "pi",
        AgentKind::Claude => "claude",
        AgentKind::Agy => "agy",
        AgentKind::Codex => "codex",
    }
}

pub fn parse_agent_kind(raw: &str) -> Option<AgentKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pi" => Some(AgentKind::Pi),
        "claude" | "cc" | "claude-code" | "claude_code" => Some(AgentKind::Claude),
        "agy" | "antigravity" => Some(AgentKind::Agy),
        "codex" | "cdx" => Some(AgentKind::Codex),
        _ => None,
    }
}

fn kitsune_home_dir() -> Result<PathBuf, String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_err(|_| "无法定位用户主目录".to_string())?;
    Ok(PathBuf::from(home).join(".pi-kitsune"))
}

pub fn bridge_config_path() -> Result<PathBuf, String> {
    Ok(kitsune_home_dir()?.join("bridge-config.json"))
}

pub fn load_bridge_config_from(path: &Path) -> BridgeConfig {
    let Ok(text) = fs::read_to_string(path) else {
        return BridgeConfig::default();
    };
    serde_json::from_str::<BridgeConfig>(&text)
        .map(BridgeConfig::normalize)
        .unwrap_or_default()
}

pub fn save_bridge_config_to(path: &Path, cfg: BridgeConfig) -> Result<BridgeConfig, String> {
    let normalized = cfg.normalize();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| format!("序列化桥接配置失败: {e}"))?;
    fs::write(&tmp, json).map_err(|e| format!("写入桥接临时配置失败: {e}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| format!("替换桥接配置文件失败: {e}"))?;
    Ok(normalized)
}

pub fn load_bridge_config() -> BridgeConfig {
    bridge_config_path()
        .map(|p| load_bridge_config_from(&p))
        .unwrap_or_default()
}

#[tauri::command]
pub fn read_bridge_config() -> Result<BridgeConfig, String> {
    Ok(load_bridge_config())
}

#[tauri::command]
pub fn write_bridge_config(config: BridgeConfig) -> Result<BridgeConfig, String> {
    let path = bridge_config_path()?;
    save_bridge_config_to(&path, config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_config_normalizes_bounds_and_roundtrips() {
        let dir = std::env::temp_dir().join(format!("kitsune-bcfg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("bridge-config.json");

        let mut cfg = BridgeConfig::default();
        cfg.enabled = true;
        cfg.max_depth = 99;
        cfg.max_calls_per_turn = 0;
        cfg.max_concurrent_targets = 10;
        cfg.default_timeout_sec = 5;
        cfg.default_inactivity_timeout_sec = 99999;
        cfg.max_auto_wake_turns = 0;
        cfg.allow_agent_worktree_merge = true;
        cfg.claude_worker_max_budget_usd = -1.0;

        let saved = save_bridge_config_to(&path, cfg).unwrap();
        assert_eq!(saved.max_depth, 2);
        assert_eq!(saved.max_calls_per_turn, 1);
        assert_eq!(saved.max_concurrent_targets, 4);
        assert_eq!(saved.default_timeout_sec, 30);
        assert_eq!(saved.default_inactivity_timeout_sec, 3600);
        assert_eq!(saved.max_auto_wake_turns, 1);
        assert!(saved.allow_agent_worktree_merge);
        assert!((saved.claude_worker_max_budget_usd - 0.5).abs() < 1e-6);

        let loaded = load_bridge_config_from(&path);
        assert_eq!(loaded, saved);
        assert!(loaded.partners.contains_key("codex"));
        assert!(loaded.partners.contains_key("claude"));
        assert!(loaded.partners.contains_key("agy"));
        assert!(loaded.partners.contains_key("pi"));

        // 验证旧版缺少新字段的配置文件可无缝反序列化并填充安全默认值
        let legacy_json = r#"{"enabled":true,"allowExecute":false,"maxDepth":1}"#;
        let legacy: BridgeConfig = serde_json::from_str::<BridgeConfig>(legacy_json)
            .unwrap()
            .normalize();
        assert_eq!(legacy.default_inactivity_timeout_sec, 600);
        assert_eq!(legacy.max_auto_wake_turns, 8);
        assert!(!legacy.allow_agent_worktree_merge);

        let _ = fs::remove_dir_all(&dir);
    }
}
