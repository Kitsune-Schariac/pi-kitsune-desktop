// M4: 会话文件系统数据源 (独立于 pi 子进程, 纯文件扫描)
// 数据源: ~/.pi/agent/sessions/ 目录 + settings.json / models.json
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 侧边栏项目节点
#[derive(Serialize, Deserialize, Clone)]
pub struct ProjectInfo {
    pub path: String,          // 反解后的项目路径 (如 C:\workspace\hanjiang\xxx)
    pub display_name: String,  // 展示名 (路径最后一段)
    pub sessions: Vec<SessionInfo>,
}

/// 单个会话文件
#[derive(Serialize, Deserialize, Clone)]
pub struct SessionInfo {
    pub file_name: String,    // 时间戳_uuid.jsonl
    pub session_path: String, // 绝对路径
    pub timestamp: String,    // 文件名里的 UTC 时间戳
    pub session_id: String,   // uuid
    pub preview: String,      // 首条 user 消息摘要
    pub mtime_ms: Option<u64>, // 文件最后修改时间 (毫秒); 元数据不可得时为 None
    /// 所属 Agent 类型 (默认 Pi, 供前端展示徽标与按 Agent 过滤)
    #[serde(default = "crate::backends::AgentKind::pi_default")]
    pub agent_kind: crate::backends::AgentKind,
}

/// pi 配置目录。必须与 spawn 出来的 pi 同源: pi 认 `PI_CODING_AGENT_DIR` 覆盖默认目录
/// (pi config.js getAgentDir), 桌面端写死 `~/.pi/agent` 的话, 设了这个变量时面板改的
/// models.json 与会话实际加载的不是同一份。
pub(crate) fn agent_dir() -> Result<PathBuf, String> {
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map_err(|_| "无法确定用户主目录".to_string())?;
    Ok(resolve_agent_dir(std::env::var("PI_CODING_AGENT_DIR").ok(), &home))
}

/// 对齐 pi: 变量为空串等同未设置 (JS 里空串为假); 前导 `~` 展开为主目录
fn resolve_agent_dir(env_dir: Option<String>, home: &str) -> PathBuf {
    match env_dir.as_deref() {
        Some("") | None => PathBuf::from(home).join(".pi").join("agent"),
        Some("~") => PathBuf::from(home),
        Some(dir) => match dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\")) {
            Some(rest) => PathBuf::from(home).join(rest),
            None => PathBuf::from(dir),
        },
    }
}

/// sessions 根目录 (canonicalize 失败时回退原始路径, 供路径越界校验用)
/// agent_dir 失败必须上抛: 回退空路径会让 starts_with("") 恒真 → 越界校验 fail-open (安全回归)
fn sessions_root() -> Result<PathBuf, String> {
    let sessions = agent_dir()?.join("sessions");
    Ok(sessions.canonicalize().unwrap_or(sessions))
}

/// 目录名有损反解 (回退方案): pi 编码是 replace(/[/\\:]/g,"-"), `-` 无法区分分隔符和字面量
/// 权威路径来自会话文件首行 cwd, 这里只做近似: 首段补盘符冒号, 其余按字面量保留
fn decode_project_dir(dir_name: &str) -> String {
    let inner = dir_name.trim_matches('-');
    let parts: Vec<&str> = inner.split("--").filter(|s| !s.is_empty()).collect();
    let mut out = String::new();
    for (i, seg) in parts.iter().enumerate() {
        if i > 0 {
            out.push('\\');
        }
        // 首段单字母 = Windows 盘符 (C:)
        if i == 0 && seg.len() == 1 && seg.chars().next().unwrap().is_ascii_alphabetic() {
            out.push_str(&format!("{}:", seg));
        } else {
            out.push_str(seg);
        }
    }
    out
}

/// 文件名时间戳 (如 `2026-06-15T16-43-55-288Z`) 转 UNIX 毫秒。
/// 注意格式与 ISO 不同: Windows 文件名不能含 `:`, pi 把时分秒间的冒号换成了 `-`。
/// 解析失败返回 None (回退排序路径不 panic)。
fn parse_file_ts_ms(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    // 固定 24 字符: YYYY-MM-DD(10) T HH-MM-SS(8) - mmm(3) Z
    if b.len() != 24 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T'
        || b[13] != b'-' || b[16] != b'-' || b[19] != b'-' || b[23] != b'Z' {
        return None;
    }
    let num = |from: usize, to: usize| -> Option<i64> {
        let mut v: i64 = 0;
        for &c in &b[from..to] {
            if !c.is_ascii_digit() {
                return None;
            }
            v = v * 10 + (c - b'0') as i64;
        }
        Some(v)
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, se, ms) = (num(11, 13)?, num(14, 16)?, num(17, 19)?, num(20, 23)?);
    if !(1..=12).contains(&mo) || h > 23 || mi > 59 || se > 59 || ms > 999 {
        return None;
    }
    // 日有效性: 当月天数 (闰年 2 月 29)
    let leap = (y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)) as i64;
    let dim = [31, 28 + leap, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][(mo - 1) as usize];
    if d < 1 || d > dim {
        return None;
    }
    // days_from_civil (Howard Hinnant): 公历日期 → 距 1970-01-01 天数, 与 behavior_stats::parse_iso_ms 同款
    let yy = if mo <= 2 { y - 1 } else { y };
    let era = yy / 400;
    let yoe = yy - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some((days * 86_400 + h * 3_600 + mi * 60 + se) as u64 * 1000 + ms as u64)
}

/// 会话预览: 读首行 session 头 (取 cwd + uuid) + 最新 session_info name + 首条 user 消息前 100 字符
/// 返回 (session_id, preview, cwd) — cwd 是会话头里的权威项目路径
fn read_session_preview(path: &Path) -> (String, String, String) {
    let Ok(file) = std::fs::File::open(path) else {
        return (String::new(), String::new(), String::new());
    };
    use std::io::BufRead;
    let reader = std::io::BufReader::new(file);
    let mut session_id = String::new();
    let mut cwd = String::new();
    let mut preview = String::new();
    let mut info_name: Option<String> = None;
    for line in reader.lines().take(500) {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            // 首行 session 头: 取 uuid + 权威 cwd
            Some("session") => {
                session_id = v
                    .get("id")
                    .and_then(|i| i.as_str())
                    .unwrap_or("")
                    .to_string();
                cwd = v
                    .get("cwd")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .to_string();
            }
            // 重命名记录 (set_session_name): 最新一条优先作为标题
            Some("session_info") => {
                let name = v.get("name").and_then(|n| n.as_str()).unwrap_or("");
                if !name.is_empty() {
                    info_name = Some(name.to_string());
                }
            }
            // 第一条 user 消息: 取 text 块拼接, 截断 100 字符后停止
            Some("message") => {
                let Some(msg) = v.get("message") else { continue };
                if msg.get("role").and_then(|r| r.as_str()) != Some("user") {
                    continue;
                }
                let text = msg
                    .get("content")
                    .and_then(|c| c.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|block| {
                                if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                                    block.get("text").and_then(|t| t.as_str())
                                } else {
                                    None
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
                if !text.is_empty() {
                    let mut chars = text.chars();
                    preview = chars.by_ref().take(100).collect::<String>();
                    if chars.next().is_some() {
                        preview.push('…');
                    }
                    break;
                }
            }
            _ => {}
        }
    }
    // 有 session_info 重命名记录时, 标题优先用 name; 否则用首条 user 消息
    if let Some(name) = info_name {
        preview = name;
    }
    (session_id, preview, cwd)
}

/// 扫描多源本地会话目录 (`~/.pi/agent/sessions/` + `~/.claude/projects/`):
/// 同项目 (cwd 大小写与斜杠归一化一致) 合并归组, 会话按最后修改时间倒序混排。
#[tauri::command]
pub fn list_projects_and_sessions() -> Result<Vec<ProjectInfo>, String> {
    use std::collections::HashMap;

    let norm_key = |p: &str| p.trim_end_matches(['\\', '/']).replace('\\', "/").to_ascii_lowercase();
    let mut by_key: HashMap<String, ProjectInfo> = HashMap::new();

    // 1. 扫描 PI 会话目录 (不存在时安静降级, 允许仅使用 Claude/其他 Agent)
    if let Ok(sessions_root) = agent_dir().map(|d| d.join("sessions")) {
        if let Ok(entries) = std::fs::read_dir(&sessions_root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(dir_name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                    continue;
                };
                let mut sessions: Vec<SessionInfo> = Vec::new();
                let mut project_cwd: Option<String> = None;
                let Ok(files) = std::fs::read_dir(&path) else { continue };
                for f in files.flatten() {
                    let fpath = f.path();
                    if fpath.is_dir() || fpath.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                        continue;
                    }
                    let Some(file_name) = f.file_name().to_str().map(|s| s.to_string()) else {
                        continue;
                    };
                    let (ts, uuid) = match file_name.split_once('_') {
                        Some((ts, rest)) => (ts.to_string(), rest.trim_end_matches(".jsonl").to_string()),
                        None => continue,
                    };
                    let (id, preview, cwd) = read_session_preview(&fpath);
                    if project_cwd.is_none() && !cwd.is_empty() {
                        project_cwd = Some(cwd);
                    }
                    let mtime_ms = std::fs::metadata(&fpath)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64);
                    sessions.push(SessionInfo {
                        session_id: if id.is_empty() { uuid } else { id },
                        file_name,
                        session_path: fpath.to_string_lossy().to_string(),
                        timestamp: ts,
                        preview,
                        mtime_ms,
                        agent_kind: crate::backends::AgentKind::Pi,
                    });
                }
                let path_str = project_cwd.unwrap_or_else(|| decode_project_dir(&dir_name));
                let key = norm_key(&path_str);
                let display_name = Path::new(&path_str)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path_str.clone());
                let entry = by_key.entry(key).or_insert_with(|| ProjectInfo {
                    display_name,
                    path: path_str,
                    sessions: Vec::new(),
                });
                entry.sessions.extend(sessions);
            }
        }
    }

    // 2. 扫描 Claude Code 会话目录并按归一化 cwd 合并
    for (cwd, sess) in crate::backends::claude::history::list_claude_sessions() {
        let key = norm_key(&cwd);
        let display_name = Path::new(&cwd)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| cwd.clone());
        let entry = by_key.entry(key).or_insert_with(|| ProjectInfo {
            display_name,
            path: cwd,
            sessions: Vec::new(),
        });
        entry.sessions.push(sess);
    }

    // 3. 扫描 Antigravity CLI (`~/.gemini/antigravity-cli/`) 历史会话并按归一化 cwd 合并
    for (cwd, sess) in crate::backends::acp::history::list_agy_sessions() {
        let key = norm_key(&cwd);
        let display_name = Path::new(&cwd)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| cwd.clone());
        let entry = by_key.entry(key).or_insert_with(|| ProjectInfo {
            display_name,
            path: cwd,
            sessions: Vec::new(),
        });
        entry.sessions.push(sess);
    }

    // 4. 扫描 Codex CLI (`~/.codex/`) 历史会话并按归一化 cwd 合并
    for (cwd, sess) in crate::backends::codex::history::list_codex_sessions() {
        let key = norm_key(&cwd);
        let display_name = Path::new(&cwd)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| cwd.clone());
        let entry = by_key.entry(key).or_insert_with(|| ProjectInfo {
            display_name,
            path: cwd,
            sessions: Vec::new(),
        });
        entry.sessions.push(sess);
    }

    let registry = crate::runtime::registry::global_registry();
    let mut projects: Vec<ProjectInfo> = by_key.into_values().collect();
    for p in &mut projects {
        // 过滤已登记的 Kitsune 编排会话（群聊成员 / 桥接 Worker），防止刷爆常规单聊侧栏
        p.sessions.retain(|s| {
            registry
                .matches_native_session(
                    s.agent_kind,
                    Some(&s.session_id),
                    Some(&s.session_path),
                )
                .is_none()
        });
        p.sessions.sort_by(|a, b| {
            b.mtime_ms
                .unwrap_or_else(|| parse_file_ts_ms(&b.timestamp).unwrap_or(0))
                .cmp(&a.mtime_ms.unwrap_or_else(|| parse_file_ts_ms(&a.timestamp).unwrap_or(0)))
        });
    }
    projects.retain(|p| !p.sessions.is_empty());
    projects.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(projects)
}

/// 路径安全校验: 校验 path 位于 sessions 根目录内, 返回 canonicalize 后的绝对路径
/// 命令层职责 (解析函数本身不做校验, 便于纯解析测试用任意路径)
pub(crate) fn ensure_within_sessions(path: &Path) -> Result<PathBuf, String> {
    let target_abs = path.canonicalize().map_err(|e| format!("会话文件不存在: {e}"))?;
    if !target_abs.starts_with(sessions_root()?) {
        return Err("拒绝读取 sessions 目录外的文件".into());
    }
    Ok(target_abs)
}

/// 解析会话 jsonl 为 entries (零 pi 进程依赖, ~1ms):
/// 逐行解析, 空行/坏行跳过, 过滤 session 头, 其余原样 JSON 透传
/// 契约对齐 pi get_entries (getEntries = fileEntries.filter(e => e.type !== "session")), 前端 mapHistoryEntries 可零改动复用
/// 注意: 调用方须先做路径安全校验 (ensure_within_sessions)
pub(crate) fn read_session_entries(path: &Path) -> Result<Vec<serde_json::Value>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("读取会话文件失败: {e}"))?;
    use std::io::BufRead;
    let reader = std::io::BufReader::new(file);
    let mut entries = Vec::new();
    for line in reader.lines() {
        let line = line.map_err(|e| format!("读取会话文件失败: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        // 坏行容错: 单行 JSON 解析失败跳过 (文件追加中读到半行、手改坏行等)
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        // 过滤 session 头: 首行 type=="session" (pi getEntries 同样过滤)
        if v.get("type").and_then(|t| t.as_str()) == Some("session") {
            continue;
        }
        entries.push(v);
    }
    Ok(entries)
}

/// 目录项 (文件树懒加载用)
#[derive(Serialize)]
pub struct DirEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,  // 文件大小字节 (目录为 None)
    pub mtime: Option<u64>, // 修改时间戳秒 (不可得为 None)
}

/// Windows verbatim 前缀 (\\?\) 转普通路径: canonicalize 产物会带前缀,
/// 但发给 agent 的引用路径必须是干净格式 (跨工具链兼容)
fn to_plain_path(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\")
        .map(|x| x.to_string())
        .unwrap_or_else(|| s.to_string())
}

/// 列出目录内容 (文件树懒加载): 目录优先, 各自按名称排序
/// root 参数用于越界校验: 只允许浏览 root 内的路径 (文件树从项目根起步)
#[tauri::command]
pub fn list_dir(root: String, path: String) -> Result<Vec<DirEntry>, String> {
    let root_abs = std::fs::canonicalize(&root)
        .unwrap_or_else(|_| PathBuf::from(&root));
    let dir_abs = std::fs::canonicalize(&path)
        .unwrap_or_else(|_| PathBuf::from(&path));
    if !dir_abs.starts_with(&root_abs) {
        return Err("拒绝浏览项目根目录外的路径".into());
    }
    let mut entries = Vec::new();
    for item in std::fs::read_dir(&dir_abs).map_err(|e| format!("读取目录失败: {e}"))? {
        let item = item.map_err(|e| format!("读取目录项失败: {e}"))?;
        let meta = item.metadata().map_err(|e| format!("读取元信息失败: {e}"))?;
        entries.push(DirEntry {
            name: item.file_name().to_string_lossy().to_string(),
            path: to_plain_path(&item.path()),
            is_dir: meta.is_dir(),
            size: if meta.is_file() { Some(meta.len()) } else { None },
            mtime: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs()),
        });
    }
    // 目录优先, 各自按名称不区分大小写排序
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(entries)
}

/// 常见重目录递归扫描时跳过: 与前端 FileTreePicker 的 HIDDEN_DIRS 对齐,
/// 避免 node_modules/.git 等目录把 @ 引用候选列表撑爆/拖慢扫描;
/// pub(crate) 供 search.rs (Everything 搜索) 复用同一份重目录清单
pub(crate) const SKIP_DIRS: &[&str] = &[
    "node_modules", ".git", "dist", "target", ".next", ".turbo",
    "build", ".cache", "__pycache__", ".venv", "venv", ".trellis",
];

/// 递归扫描项目全部文件 (@ 引用文件源): 手写 std::fs, 只收文件不收目录,
/// 跳过重目录, 目录序遍历按名称排序保证输出稳定; 大项目由前端异步 loading 态承接
#[tauri::command]
pub fn list_files_recursive(root: String) -> Result<Vec<DirEntry>, String> {
    let root_path = PathBuf::from(&root);
    let meta = std::fs::metadata(&root_path).map_err(|e| format!("项目目录不可读: {e}"))?;
    if !meta.is_dir() {
        return Err("项目根不是目录".into());
    }

    fn walk(dir: &Path, out: &mut Vec<DirEntry>) -> Result<(), String> {
        let mut items: Vec<(std::ffi::OsString, std::fs::Metadata)> = Vec::new();
        for item in std::fs::read_dir(dir).map_err(|e| format!("读取目录失败: {e}"))? {
            // 单条目读失败 (权限/占用/OneDrive 占位) 直接跳过: @ 引用是低风险功能, 一颗老鼠屎不坏一锅汤
            let Ok(item) = item else { continue; };
            // metadata() 不跟随 symlink: symlink 的 is_dir/is_file 均 false → 静默跳过,
            // 恰好防符号链接循环 + 防越出项目根 (指向文件的链接也因此不进候选, 已知取舍)
            let Ok(meta) = item.metadata() else { continue; };
            items.push((item.file_name(), meta));
        }
        // 先收集再按名称排序: 保证输出顺序稳定 (子目录递归顺序确定)
        items.sort_by(|a, b| a.0.to_string_lossy().to_lowercase().cmp(&b.0.to_string_lossy().to_lowercase()));
        for (name, meta) in items {
            let path = dir.join(&name);
            let name_str = name.to_string_lossy();
            if meta.is_dir() {
                if !SKIP_DIRS.contains(&name_str.as_ref()) {
                    // 子目录不可读仅跳过该目录, 不中断整个扫描 (与单条目容错同理)
                    let _ = walk(&path, out);
                }
            } else if meta.is_file() {
                out.push(DirEntry {
                    name: name_str.to_string(),
                    path: to_plain_path(&path),
                    is_dir: false,
                    size: Some(meta.len()),
                    mtime: meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs()),
                });
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    walk(&root_path, &mut files)?;
    Ok(files)
}

/// 读取历史会话 entries (前端「引用会话消息」用): 兼容 PI / Claude / AGY CLI / Codex 四源并做路径安全校验
#[tauri::command]
pub fn read_session_entries_public(session_path: String) -> Result<Vec<serde_json::Value>, String> {
    let p = Path::new(&session_path);
    if let Ok(abs) = ensure_within_sessions(p) {
        return read_session_entries(&abs);
    }
    if let Ok(abs) = crate::backends::claude::history::ensure_within_claude_projects(p) {
        return crate::backends::claude::history::read_claude_session_entries(&abs);
    }
    if let Ok(abs) = crate::backends::codex::history::ensure_within_codex_sessions(p) {
        let tid = crate::backends::codex::history::extract_codex_thread_id(&abs.to_string_lossy())
            .ok_or_else(|| "无法解析 Codex 会话 ID".to_string())?;
        return Ok(crate::backends::codex::history::read_codex_session_entries(
            &tid,
            Some(&abs),
        ));
    }
    let abs = crate::backends::acp::history::ensure_within_agy_conversations(p)?;
    let sid = abs
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "无法解析 Antigravity 会话 ID".to_string())?;
    Ok(crate::backends::acp::history::read_agy_transcript_entries(sid))
}

/// 删除会话文件 (校验路径必须位于 PI / Claude / AGY CLI / Codex 会话根目录下, 防误删任意路径)
#[tauri::command]
pub fn delete_session_file(session_path: String) -> Result<(), String> {
    let p = PathBuf::from(&session_path);
    if crate::backends::acp::history::ensure_within_agy_conversations(&p).is_ok() {
        return crate::backends::acp::history::delete_agy_session(&p);
    }
    if crate::backends::codex::history::ensure_within_codex_sessions(&p).is_ok() {
        return crate::backends::codex::history::delete_codex_session(&p);
    }
    let target_abs = ensure_within_sessions(&p)
        .or_else(|_| crate::backends::claude::history::ensure_within_claude_projects(&p))?;
    std::fs::remove_file(&target_abs).map_err(|e| format!("删除失败: {e}"))?;
    crate::token_stats::remove_index_file(&target_abs);
    Ok(())
}

/// 按扩展名判定图片并给出 mimeType; 非图片返回 None。
/// 引用选择器与粘贴/拖入附件 (attach.rs) 共用, 保证两条入口对「什么算图片」口径一致
pub(crate) fn image_mime(path: &std::path::Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

/// 读取文件用于上下文引用: 图片 → base64, 文本 → 内容 (100KB 截断)
/// 返回 { kind: "image", data, mimeType, fileName } 或 { kind: "text", content, fileName }
#[tauri::command]
pub fn read_file_for_context(file_path: String) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    let path = PathBuf::from(&file_path);
    if !path.is_file() {
        return Err("文件不存在".into());
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    // 图片: base64 + mimeType (走 pi prompt 的 images 字段)
    if let Some(mime) = image_mime(&path) {
        let data = std::fs::read(&path).map_err(|e| format!("读取失败: {e}"))?;
        return Ok(serde_json::json!({
            "kind": "image",
            "data": base64::engine::general_purpose::STANDARD.encode(&data),
            "mimeType": mime,
            "fileName": file_name,
        }));
    }
    // 文本: UTF-8 内容, 100KB 截断; 行数/大小供引用 chips 元信息展示
    let bytes = std::fs::read(&path).map_err(|e| format!("读取失败: {e}"))?;
    let raw = String::from_utf8_lossy(&bytes);
    let lines = raw.lines().count();
    let content: String = if raw.chars().count() > 100_000 {
        raw.chars().take(100_000).collect::<String>() + "\n…(内容过长已截断)"
    } else {
        raw.to_string()
    };
    Ok(serde_json::json!({
        "kind": "text",
        "content": content,
        "fileName": file_name,
        "path": path.to_string_lossy(),
        "size": bytes.len(),
        "lines": lines,
    }))
}

/// skill / package / provider 列表 (只读, 不修改 pi 配置)
/// { skills: [{name, description, path}], packages: [String], providers: [String] }
#[tauri::command]
pub fn list_skills_and_packages() -> Result<serde_json::Value, String> {
    let agent = agent_dir()?;
    // skills: ~/.pi/agent/skills/<name>/SKILL.md 的 frontmatter (name/description)
    let mut skills = Vec::new();
    let skills_root = agent.join("skills");
    if let Ok(entries) = std::fs::read_dir(&skills_root) {
        for entry in entries.flatten() {
            let skill_dir = entry.path();
            if !skill_dir.is_dir() {
                continue;
            }
            let skill_md = skill_dir.join("SKILL.md");
            if !skill_md.is_file() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&skill_md) else { continue };
            let mut name = entry.file_name().to_string_lossy().to_string();
            let mut description = String::new();
            // frontmatter: ---\nname: xxx\ndescription: xxx\n---
            if let Some(rest) = text.strip_prefix("---") {
                if let Some(end) = rest.find("\n---") {
                    let fm = &rest[..end];
                    for line in fm.lines() {
                        if let Some(v) = line.strip_prefix("name:") {
                            name = v.trim().to_string();
                        } else if let Some(v) = line.strip_prefix("description:") {
                            description = v.trim().to_string();
                        }
                    }
                }
            }
            skills.push(serde_json::json!({
                "name": name,
                "description": description,
                "path": skill_md.to_string_lossy().to_string(),
            }));
        }
    }
    // packages + 默认偏好: settings.json
    let mut packages = Vec::new();
    let mut defaults = serde_json::json!({});
    let settings_path = agent.join("settings.json");
    if let Ok(text) = std::fs::read_to_string(&settings_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            packages = v
                .get("packages")
                .and_then(|p| p.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|s| s.as_str().map(|s| s.to_string()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            defaults = serde_json::json!({
                "defaultProvider": v.get("defaultProvider").and_then(|x| x.as_str()).unwrap_or(""),
                "defaultModel": v.get("defaultModel").and_then(|x| x.as_str()).unwrap_or(""),
                "defaultThinkingLevel": v.get("defaultThinkingLevel").and_then(|x| x.as_str()).unwrap_or(""),
            });
        }
    }
    // providers: models.json 的顶层键
    let mut providers = Vec::new();
    let models_path = agent.join("models.json");
    if let Ok(text) = std::fs::read_to_string(&models_path) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            providers = v
                .get("providers")
                .and_then(|p| p.as_object())
                .map(|obj| obj.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            providers.sort();
        }
    }
    Ok(serde_json::json!({
        "skills": skills,
        "packages": packages,
        "providers": providers,
        "defaults": defaults,
    }))
}

/// 获取会话 jsonl 文件修改时间 (ms 时间戳); 文件不存在或无路径返回 None
/// 供前端 mtime 守卫: 切回会话时比对磁盘 mtime 与缓存 baseline, 没变就不重读 entries
#[tauri::command]
pub fn get_session_file_mtime(session_path: Option<String>) -> Result<Option<f64>, String> {
    let Some(path) = session_path else { return Ok(None) };
    let p = PathBuf::from(&path);
    if !p.is_file() {
        return Ok(None);
    }
    let modified = std::fs::metadata(&p)
        .map_err(|e| format!("读取文件元数据失败: {e}"))?
        .modified()
        .map_err(|e| format!("读取修改时间失败: {e}"))?;
    let ms = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("时间转换失败: {e}"))?
        .as_millis() as f64;
    Ok(Some(ms))
}

/// 单趟扫描会话 jsonl，累计所有 assistant 消息的 usage.cost 分项。
/// 无分项字段（如 OpenAI 兼容或无成本模型）返回 None，避免前端误将全 0 当作权威分项。
pub(crate) fn read_session_cost_breakdown(path: &Path) -> Result<Option<crate::backends::CostBreakdown>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("读取会话文件失败: {e}"))?;
    use std::io::BufRead;
    let reader = std::io::BufReader::new(file);
    let mut sum = crate::backends::CostBreakdown::default();
    let mut seen = false;
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) != Some("message") {
            continue;
        }
        let Some(msg) = v.get("message") else { continue };
        if msg.get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let Some(cost) = msg.get("usage").and_then(|u| u.get("cost")) else {
            continue;
        };
        let ci = cost.get("input").and_then(|x| x.as_f64());
        let co = cost.get("output").and_then(|x| x.as_f64());
        let cr = cost.get("cacheRead").and_then(|x| x.as_f64());
        let cw = cost.get("cacheWrite").and_then(|x| x.as_f64());
        if ci.is_some() || co.is_some() || cr.is_some() || cw.is_some() {
            seen = true;
            let i = ci.unwrap_or(0.0);
            let o = co.unwrap_or(0.0);
            let r = cr.unwrap_or(0.0);
            let w = cw.unwrap_or(0.0);
            sum.input += i;
            sum.output += o;
            sum.cache_read += r;
            sum.cache_write += w;
            sum.total += cost
                .get("total")
                .and_then(|x| x.as_f64())
                .unwrap_or(i + o + r + w);
        }
    }
    Ok(if seen { Some(sum) } else { None })
}

/// 获取指定 pi 会话文件的分项费用聚合（非 sessions 根目录内或文件不存在时安静返回 None）
#[tauri::command]
pub fn get_session_cost_breakdown(
    session_path: Option<String>,
) -> Result<Option<crate::backends::CostBreakdown>, String> {
    let Some(path) = session_path.filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let p = PathBuf::from(&path);
    if !p.is_file() {
        return Ok(None);
    }
    let Ok(abs) = ensure_within_sessions(&p) else {
        return Ok(None);
    };
    read_session_cost_breakdown(&abs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造临时 jsonl: session 头 + 3 条有效行 (user/assistant含toolCall/model_change) + 坏行 + 空行
    fn write_fixture(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join("fixture.jsonl");
        let lines = [
            r#"{"type":"session","version":3,"id":"sess-1","cwd":"C:\\workspace\\demo"}"#,
            r#"{"type":"message","id":"m1","parentId":null,"timestamp":"2026-08-05T00:00:00.000Z","message":{"role":"user","content":[{"type":"text","text":"你好"}]}}"#,
            r#"{"type":"message","id":"m2","parentId":"m1","timestamp":"2026-08-05T00:00:01.000Z","message":{"role":"assistant","provider":"huoshan","model":"glm-5.2","content":[{"type":"thinking","thinking":"想"},{"type":"text","text":"回复"},{"type":"toolCall","id":"t1","name":"bash","arguments":{"command":"ls"}}]}}"#,
            r#"{"type":"model_change","id":"mc1","parentId":null,"timestamp":"2026-08-05T00:00:02.000Z","provider":"huoshan","modelId":"glm-5.2"}"#,
            "this is not json",
            "",
        ];
        std::fs::write(&p, lines.join("\n")).unwrap();
        p
    }

    /// 契约对齐 pi getEntries: 过滤 session 头 + 坏行/空行跳过 + 其余原样透传
    #[test]
    fn parses_entries_aligned_with_pi_contract() {
        let dir = std::env::temp_dir().join(format!("sfe_parse_{}", std::process::id()));
        let p = write_fixture(&dir);
        let entries = read_session_entries(&p).unwrap();
        // session 头被过滤, 坏行/空行跳过 → 剩 3 条 (m1/m2/mc1)
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0]["type"], "message");
        assert_eq!(entries[0]["id"], "m1");
        // message 内部结构原样透传 (前端 mapHistoryEntries 依赖的字段)
        let msg = &entries[1]["message"];
        assert_eq!(msg["role"], "assistant");
        assert_eq!(msg["content"][0]["type"], "thinking");
        assert_eq!(msg["content"][2]["type"], "toolCall");
        assert_eq!(msg["content"][2]["arguments"]["command"], "ls");
        assert_eq!(entries[2]["type"], "model_change");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 路径越界拒绝: 系统临时目录必然不在 ~/.pi/agent/sessions 内
    #[test]
    fn rejects_path_outside_sessions_root() {
        let outside = std::env::temp_dir().join(format!("sfe_outside_{}.jsonl", std::process::id()));
        std::fs::write(&outside, "{}").unwrap();
        let err = ensure_within_sessions(&outside).unwrap_err();
        assert!(err.contains("拒绝"), "错误信息应说明拒绝读取: {err}");
        std::fs::remove_file(&outside).ok();
    }

    /// 配置目录解析: 未设置 / 空串回退默认, 绝对路径原样, 前导 ~ 展开 (直接传值, 不改进程环境)
    #[test]
    fn resolves_agent_dir_like_pi() {
        let home = r"C:\Users\u";
        let default = PathBuf::from(home).join(".pi").join("agent");
        assert_eq!(resolve_agent_dir(None, home), default);
        assert_eq!(resolve_agent_dir(Some(String::new()), home), default);
        assert_eq!(resolve_agent_dir(Some(r"D:\sandbox\agent".into()), home), PathBuf::from(r"D:\sandbox\agent"));
        assert_eq!(resolve_agent_dir(Some("~".into()), home), PathBuf::from(home));
        assert_eq!(resolve_agent_dir(Some("~/pi-alt".into()), home), PathBuf::from(home).join("pi-alt"));
        assert_eq!(resolve_agent_dir(Some(r"~\pi-alt".into()), home), PathBuf::from(home).join("pi-alt"));
    }

    /// 文件不存在 → 明确错误
    #[test]
    fn rejects_missing_file() {
        let p = std::env::temp_dir().join(format!("sfe_missing_{}.jsonl", std::process::id()));
        let err = read_session_entries(&p).unwrap_err();
        assert!(err.contains("读取会话文件失败"), "错误信息应带定位: {err}");
    }

    /// 文件名时间戳解析: 与 ISO 时间戳 (behavior_stats 已测) 跨格式对拍,
    /// 确保排序回退键与 mtime 同域可比
    #[test]
    fn parses_file_name_timestamp() {
        assert_eq!(parse_file_ts_ms("1970-01-01T00-00-00-000Z"), Some(0));
        assert_eq!(parse_file_ts_ms("2026-06-15T16-43-55-288Z"), Some(1781541835288));
        // 非闰年 2 月无 29 日; 日历累计正确性: 2024 闰年 2-29 有效, 2023 无效
        assert_eq!(parse_file_ts_ms("2024-02-29T00-00-00-000Z"), Some(1709164800000));
        assert_eq!(parse_file_ts_ms("2023-02-29T00-00-00-000Z"), None);
        // 非法输入回 None
        assert_eq!(parse_file_ts_ms(""), None);
        assert_eq!(parse_file_ts_ms("2026-06-15T16:43:55.288Z"), None); // ISO 冒号格式不是文件名格式
        assert_eq!(parse_file_ts_ms("2026-06-15T16-43-55-288"), None); // 缺 Z
        assert_eq!(parse_file_ts_ms("2026-13-01T00-00-00-000Z"), None); // 月越界
        assert_eq!(parse_file_ts_ms("2026-06-15T99-00-00-000Z"), None); // 时越界
    }

    /// 排序: mtime 优先, mtime 缺失时回退文件名时间戳, 均按新→旧
    #[test]
    fn session_sort_uses_mtime_with_name_fallback() {
        let mk = |ts: &str, mtime_ms: Option<u64>| SessionInfo {
            file_name: format!("{ts}_uuid.jsonl"),
            session_path: String::new(),
            timestamp: ts.to_string(),
            session_id: String::new(),
            preview: String::new(),
            mtime_ms,
            agent_kind: crate::backends::AgentKind::Pi,
        };
        // 时间戳 → 对应毫秒 (量级一致, 避免夹具自身引入倒挂)
        let _jan = parse_file_ts_ms("2026-01-01T00-00-00-000Z").unwrap();
        let jun = parse_file_ts_ms("2026-06-01T00-00-00-000Z").unwrap();
        let mut sessions = vec![
            // 旧文件名 + 新 mtime (刚活动过) → 应排最前
            mk("2026-01-01T00-00-00-000Z", Some(jun)),
            // 新文件名 + 无 mtime → 回退文件名, 应排第二
            mk("2026-06-01T00-00-00-000Z", None),
            // 旧文件名 + 无 mtime → 回退文件名, 应排第三
            mk("2026-01-01T00-00-00-000Z", None),
            // 文件名解析失败 (异常名) + 无 mtime → 当 0 排最后, 不 panic
            mk("garbage", None),
        ];
        sessions.sort_by(|a, b| {
            b.mtime_ms
                .unwrap_or_else(|| parse_file_ts_ms(&b.timestamp).unwrap_or(0))
                .cmp(&a.mtime_ms.unwrap_or_else(|| parse_file_ts_ms(&a.timestamp).unwrap_or(0)))
        });
        // 新→旧: 新 mtime > 回退新名 > 回退旧名 > 解析失败兜底
        assert_eq!(sessions[0].mtime_ms, Some(jun));
        assert_eq!(sessions[1].timestamp, "2026-06-01T00-00-00-000Z");
        assert_eq!(sessions[2].timestamp, "2026-01-01T00-00-00-000Z");
        assert_eq!(sessions[3].timestamp, "garbage");
    }

    #[test]
    fn aggregates_session_cost_breakdown() {
        let dir = std::env::temp_dir().join(format!("sfe_cost_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cost.jsonl");
        let lines = [
            r#"{"type":"session","id":"s1","cwd":"C:\\demo"}"#,
            r#"{"type":"message","message":{"role":"assistant","usage":{"input":100,"output":20,"cacheRead":200,"cacheWrite":50,"cost":{"input":0.01,"output":0.02,"cacheRead":0.002,"cacheWrite":0.005,"total":0.037}}}}"#,
            r#"{"type":"message","message":{"role":"assistant","usage":{"input":50,"output":10,"cacheRead":100,"cacheWrite":0,"cost":{"input":0.005,"output":0.01,"cacheRead":0.001,"cacheWrite":0,"total":0.016}}}}"#,
        ];
        std::fs::write(&p, lines.join("\n")).unwrap();
        let res = read_session_cost_breakdown(&p).unwrap().expect("should have breakdown");
        assert!((res.input - 0.015).abs() < 1e-9);
        assert!((res.output - 0.030).abs() < 1e-9);
        assert!((res.cache_read - 0.003).abs() < 1e-9);
        assert!((res.cache_write - 0.005).abs() < 1e-9);
        assert!((res.total - 0.053).abs() < 1e-9);
        std::fs::remove_dir_all(&dir).ok();
    }
}
