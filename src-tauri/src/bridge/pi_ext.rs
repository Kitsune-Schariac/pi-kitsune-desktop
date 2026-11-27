//! 内置 Pi 控制扩展 (`kitsune-control-ext.mjs`) 释放管理：
//! 编译期 `include_str!`，按内容 FNV-1a 64 位哈希原子落盘到 `~/.pi-kitsune/runtime/`，
//! 零修改 `~/.pi/agent/extensions/` 与 `~/.pi/agent/mcp.json`。

use std::path::PathBuf;

const CONTROL_EXT_SOURCE: &str = include_str!("kitsune-control-ext.mjs");

fn fnv1a_64_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn runtime_dir() -> Result<PathBuf, String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_err(|_| "无法确定用户主目录".to_string())?;
    Ok(PathBuf::from(home).join(".pi-kitsune").join("runtime"))
}

/// 确保内置 `kitsune-control-ext.<hash>.mjs` 已存在于 `~/.pi-kitsune/runtime/`，返回其路径。
pub fn ensure_control_extension_file() -> Result<PathBuf, String> {
    let dir = runtime_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 runtime 目录失败: {e}"))?;
    let hash = fnv1a_64_hex(CONTROL_EXT_SOURCE.as_bytes());
    let short = &hash[..12];
    let target = dir.join(format!("kitsune-control-ext.{short}.mjs"));
    if target.is_file() {
        return Ok(target);
    }
    // 清理旧哈希版本，避免目录积灰
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.starts_with("kitsune-control-ext.") && name.ends_with(".mjs") && p != target
                {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    }
    let tmp = dir.join(format!("kitsune-control-ext.{short}.mjs.tmp"));
    std::fs::write(&tmp, CONTROL_EXT_SOURCE)
        .map_err(|e| format!("写入 Pi 控制扩展临时文件失败: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换 Pi 控制扩展文件失败: {e}")
    })?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic_and_non_empty() {
        let h1 = fnv1a_64_hex(CONTROL_EXT_SOURCE.as_bytes());
        let h2 = fnv1a_64_hex(CONTROL_EXT_SOURCE.as_bytes());
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 16);
    }
}
