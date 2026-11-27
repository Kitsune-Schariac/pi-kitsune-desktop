//! 桥接调用历史持久化 (`~/.pi-kitsune/bridge/<owner>/<callId>.jsonl`)、
//! 临时无密钥 MCP 配置生成与独立 `kitsune-mcp-bridge` 路径解析。

use crate::backends::{AccessMode, AgentKind, MessageUsage};
use crate::runtime::invoker::ToolCountSummary;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeHistoryRecord {
    pub call_id: String,
    pub kind: String, // "summon" | "bridge"
    pub owner_session_id: String,
    pub worker_session_id: String,
    pub caller_kind: AgentKind,
    pub target_kind: AgentKind,
    pub mode: AccessMode,
    pub tool_call_id: Option<String>,
    pub prompt: String,
    pub prompt_preview: String,
    pub reply: String,
    pub truncated: bool,
    pub tool_summary: Vec<ToolCountSummary>,
    pub usage: Option<MessageUsage>,
    pub duration_ms: u64,
    pub status: String,
    pub error: Option<String>,
    pub started_at: u64,
    pub finished_at: u64,
}

fn kitsune_home_dir() -> Result<PathBuf, String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_err(|_| "无法定位用户主目录".to_string())?;
    Ok(PathBuf::from(home).join(".pi-kitsune"))
}

fn sanitize_segment(raw: &str) -> String {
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

pub fn bridge_history_dir(owner_session_id: &str) -> Result<PathBuf, String> {
    Ok(kitsune_home_dir()?
        .join("bridge")
        .join(sanitize_segment(owner_session_id)))
}

pub fn save_bridge_history_record_in(dir: &Path, rec: &BridgeHistoryRecord) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建桥接历史目录失败: {e}"))?;
    let file = dir.join(format!("{}.jsonl", sanitize_segment(&rec.call_id)));
    let line = serde_json::to_string(rec).map_err(|e| format!("序列化桥接历史失败: {e}"))?;
    let tmp = file.with_extension("jsonl.tmp");
    fs::write(&tmp, format!("{line}\n")).map_err(|e| format!("写入桥接历史失败: {e}"))?;
    if file.exists() {
        let _ = fs::remove_file(&file);
    }
    fs::rename(&tmp, &file).map_err(|e| format!("提交桥接历史失败: {e}"))?;
    Ok(file)
}

pub fn save_bridge_history_record(rec: &BridgeHistoryRecord) {
    if let Ok(dir) = bridge_history_dir(&rec.owner_session_id) {
        if let Err(e) = save_bridge_history_record_in(&dir, rec) {
            eprintln!("[bridge_history] 持久化失败: {e}");
        }
    }
}

pub fn read_bridge_history_in(dir: &Path) -> Vec<BridgeHistoryRecord> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(rec) = serde_json::from_str::<BridgeHistoryRecord>(trimmed) {
                out.push(rec);
            }
        }
    }
    out.sort_by_key(|r| r.started_at);
    out
}

#[tauri::command]
pub fn read_bridge_history(owner_session_id: String) -> Result<Vec<BridgeHistoryRecord>, String> {
    let dir = bridge_history_dir(&owner_session_id)?;
    Ok(read_bridge_history_in(&dir))
}

/// 生成无密钥临时 `--mcp-config` JSON（严禁包含任何 Token，凭证仅走子进程 env）。
pub fn write_keyless_claude_mcp_config(
    runtime_id: &str,
    shim_path: &Path,
) -> Result<PathBuf, String> {
    let dir = kitsune_home_dir()?.join("runtime");
    fs::create_dir_all(&dir).map_err(|e| format!("创建 runtime 目录失败: {e}"))?;
    let path = dir.join(format!("mcp-{}.json", sanitize_segment(runtime_id)));
    let payload = json!({
        "mcpServers": {
            "kitsune_bridge": {
                "command": shim_path.to_string_lossy(),
                "args": []
            }
        }
    });
    let text = serde_json::to_string_pretty(&payload)
        .map_err(|e| format!("序列化临时 MCP 配置失败: {e}"))?;
    fs::write(&path, text).map_err(|e| format!("写入临时 MCP 配置失败: {e}"))?;
    Ok(path)
}

/// 生成 Claude `--append-system-prompt-file` 静态使用说明文件（避免 `cmd /c` 命令行多行截断）。
pub fn ensure_bridge_hint_file(instructions: &str) -> Result<PathBuf, String> {
    let dir = kitsune_home_dir()?.join("runtime");
    fs::create_dir_all(&dir).map_err(|e| format!("创建 runtime 目录失败: {e}"))?;
    let path = dir.join("kitsune-bridge-instructions.txt");
    let need_write = match fs::read_to_string(&path) {
        Ok(existing) => existing != instructions,
        Err(_) => true,
    };
    if need_write {
        let tmp = dir.join("kitsune-bridge-instructions.txt.tmp");
        fs::write(&tmp, instructions).map_err(|e| format!("写入桥接提示文件失败: {e}"))?;
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path).map_err(|e| format!("提交桥接提示文件失败: {e}"))?;
    }
    Ok(path)
}

/// 启动时清理历史遗留的临时 `mcp-*.json` 文件。
pub fn cleanup_stale_runtime_files() {
    let Ok(dir) = kitsune_home_dir().map(|d| d.join("runtime")) else {
        return;
    };
    let Ok(rd) = fs::read_dir(&dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("mcp-") && name.ends_with(".json") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 解析独立轻量 `kitsune-mcp-bridge` 可执行文件路径（兼容开发态 target/ 与打包态同目录）。
pub fn resolve_bridge_shim_path() -> Result<PathBuf, String> {
    let exe_name = if cfg!(windows) {
        "kitsune-mcp-bridge.exe"
    } else {
        "kitsune-mcp-bridge"
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cur_exe) = std::env::current_exe() {
        if let Some(parent) = cur_exe.parent() {
            candidates.push(parent.join(exe_name));
            // 兼容 Tauri externalBin 目标三元组命名
            #[cfg(all(windows, target_arch = "x86_64"))]
            candidates.push(parent.join("kitsune-mcp-bridge-x86_64-pc-windows-msvc.exe"));
            if let Some(grand) = parent.parent() {
                candidates.push(grand.join(exe_name));
                candidates.push(grand.join("release").join(exe_name));
                candidates.push(grand.join("debug").join(exe_name));
            }
        }
    }
    // 开发态兜底：工作区 src-tauri/target/{debug,release}
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("src-tauri/target/debug").join(exe_name));
        candidates.push(cwd.join("src-tauri/target/release").join(exe_name));
        candidates.push(cwd.join("target/debug").join(exe_name));
        candidates.push(cwd.join("target/release").join(exe_name));
    }
    for cand in &candidates {
        if cand.is_file() {
            return Ok(cand.clone());
        }
    }
    Err(format!(
        "未找到桥接辅助程序 {exe_name}（请先执行 `cargo build --bin kitsune-mcp-bridge`）"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_roundtrips_and_skips_bad_lines() {
        let dir = std::env::temp_dir().join(format!("kitsune-bhist-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let rec = BridgeHistoryRecord {
            call_id: "bc_test_1".into(),
            kind: "bridge".into(),
            owner_session_id: "sess_1".into(),
            worker_session_id: "worker_cdx_1".into(),
            caller_kind: AgentKind::Claude,
            target_kind: AgentKind::Codex,
            mode: AccessMode::ReadOnly,
            tool_call_id: Some("toolu_123".into()),
            prompt: "审查锁序".into(),
            prompt_preview: "审查锁序".into(),
            reply: "锁序安全".into(),
            truncated: false,
            tool_summary: vec![ToolCountSummary {
                name: "read".into(),
                count: 2,
            }],
            usage: None,
            duration_ms: 1200,
            status: "ok".into(),
            error: None,
            started_at: 1000,
            finished_at: 2200,
        };
        let f = save_bridge_history_record_in(&dir, &rec).unwrap();
        assert!(f.exists());
        // 写入一个坏 jsonl 文件确保不会崩溃
        fs::write(dir.join("bad.jsonl"), "{not-json\n").unwrap();

        let list = read_bridge_history_in(&dir);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].call_id, "bc_test_1");
        assert_eq!(list[0].tool_call_id.as_deref(), Some("toolu_123"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keyless_mcp_config_contains_no_secret_fields() {
        let p = write_keyless_claude_mcp_config("test_rt_keyless", Path::new("C:/bin/shim.exe"))
            .unwrap();
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("kitsune_bridge"));
        assert!(!text.contains("KITSUNE_INSTANCE_TOKEN"));
        assert!(!text.contains("Bearer"));
        let _ = fs::remove_file(&p);
    }
}
