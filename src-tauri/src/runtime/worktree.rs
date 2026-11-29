//! 异步子代理 Git Worktree 并行隔离引擎：
//! - 统一通过 `crate::git::run_git` 执行 `git` 命令（继承 Windows `CREATE_NO_WINDOW` 与 `-c core.quotepath=false`）
//! - 在 `~/.pi-kitsune/worktrees/<repo_hash_12>/<subagent_id>` 创建独立 worktree 与分支 `kitsune/subagent/<short_id>`
//! - 支持 `.kitsune/worktree-setup.json` 严格白名单相对路径复制，拒绝路径穿越与仓库外软链逃逸
//! - 提供 Diff 审阅、`--no-ff` 安全合并（遇冲突立即 `git merge --abort` 回报清单）与清理闭环

use crate::git::run_git;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeHandle {
    pub repo_root: String,
    pub worktree_path: String,
    pub branch: String,
    pub base_commit: String,
    pub setup_copied: Vec<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiffFile {
    pub path: String,
    pub status: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDiffReport {
    pub subagent_id: String,
    pub repo_root: String,
    pub worktree_path: String,
    pub branch: String,
    pub base_commit: String,
    pub current_head: String,
    pub changed_files: Vec<WorktreeDiffFile>,
    pub patch: String,
    pub has_uncommitted_changes: bool,
    pub dirty_files: Vec<String>,
    pub merged: bool,
    pub cleaned: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeMergeResult {
    pub subagent_id: String,
    pub repo_root: String,
    pub branch: String,
    pub target_branch: String,
    pub merged_commit: String,
    pub conflicted: bool,
    pub conflict_files: Vec<String>,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeCleanupResult {
    pub subagent_id: String,
    pub branch: String,
    pub worktree_path: String,
    pub branch_deleted: bool,
    pub removed: bool,
    pub message: String,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct WorktreeSetupConfig {
    #[serde(alias = "copy_files")]
    copy_files: Vec<String>,
    #[serde(alias = "symlink_dirs")]
    symlink_dirs: Vec<String>,
}

/// 纯 Rust 实现的精简 SHA-256（用于生成稳定 `<repo_hash_12>`，避免额外 crate 依赖）。
fn sha256_hex12(input: &str) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut msg = input.as_bytes().to_vec();
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let full: String = h.iter().map(|v| format!("{v:08x}")).collect();
    full[..12].to_string()
}

fn clean_path_str(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").unwrap_or(&s).to_string()
}

fn normalize_repo_key(repo_root: &Path) -> String {
    let raw = clean_path_str(repo_root);
    let trimmed = raw.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub fn default_worktrees_base_dir() -> Result<PathBuf, String> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .ok_or_else(|| "无法定位用户主目录，无法创建 worktree 根路径".to_string())?;
    Ok(home.join(".pi-kitsune").join("worktrees"))
}

fn sanitize_id(id: &str) -> String {
    let s: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' })
        .collect();
    let trimmed = s.trim_matches('-');
    if trimmed.is_empty() {
        "subagent".to_string()
    } else {
        trimmed.to_string()
    }
}

fn short_branch_suffix(subagent_id: &str) -> String {
    let clean = sanitize_id(subagent_id);
    if clean.len() <= 20 {
        return clean;
    }
    let tail: String = clean
        .chars()
        .rev()
        .take(16)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    tail.trim_matches(['_', '-']).to_string()
}

/// 在解析 Git 仓库时校验当前 cwd 是否属于合法 Git 仓库并存在至少一个 HEAD 提交。
fn resolve_repo_and_head(cwd: &str) -> Result<(PathBuf, String, String), String> {
    let root_raw = run_git(cwd, &["rev-parse", "--show-toplevel"]).map_err(|e| {
        format!("当前工作区 ({cwd}) 不是有效的 Git 仓库，无法启用 worktree 隔离：{e}")
    })?;
    let root_trimmed = root_raw.trim();
    if root_trimmed.is_empty() {
        return Err(format!("无法定位 Git 仓库根目录 ({cwd})"));
    }
    let repo_canon = fs::canonicalize(root_trimmed).unwrap_or_else(|_| PathBuf::from(root_trimmed));
    let repo_str = clean_path_str(&repo_canon);
    let head_raw = run_git(&repo_str, &["rev-parse", "--verify", "HEAD"]).map_err(|_| {
        "当前 Git 仓库尚无任何提交（缺少 HEAD），请先完成首次提交后再派发 worktree 子代理。"
            .to_string()
    })?;
    let base_commit = head_raw.trim().to_string();
    if base_commit.is_empty() {
        return Err("无法解析仓库当前 HEAD 提交哈希".into());
    }
    Ok((repo_canon, repo_str, base_commit))
}

/// 严格校验 `.kitsune/worktree-setup.json` 中的相对路径，拒绝绝对路径、`..` 穿越、`.git` 与软链逃逸。
fn validate_relative_setup_path(repo_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("worktree-setup.json 包含空路径条目".into());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return Err(format!("禁止绝对路径配置: {trimmed}"));
    }
    let normalized = trimmed.replace('\\', "/");
    let p = Path::new(&normalized);
    if p.is_absolute() {
        return Err(format!("禁止绝对路径配置: {trimmed}"));
    }
    let mut clean_rel = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if clean_rel.as_os_str().is_empty() && s == ".git" {
                    return Err(format!("禁止复制/访问 .git 元目录: {trimmed}"));
                }
                clean_rel.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("检测到越界相对路径（禁止 `..` 或根前缀）: {trimmed}"));
            }
        }
    }
    if clean_rel.as_os_str().is_empty() {
        return Err(format!("无效 setup 路径: {trimmed}"));
    }

    let src = repo_root.join(&clean_rel);
    if src.exists() {
        let canon_repo = fs::canonicalize(repo_root)
            .map_err(|e| format!("解析仓库根路径失败: {e}"))?;
        let canon_src = fs::canonicalize(&src)
            .map_err(|e| format!("解析 setup 源路径失败 ({trimmed}): {e}"))?;
        if !canon_src.starts_with(&canon_repo) {
            return Err(format!(
                "setup 路径软链逃逸出仓库边界，已安全拦截: {trimmed}"
            ));
        }
    }
    Ok(clean_rel)
}

fn apply_worktree_setup(repo_root: &Path, wt_dir: &Path) -> Result<Vec<String>, String> {
    let setup_path = repo_root.join(".kitsune").join("worktree-setup.json");
    if !setup_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&setup_path)
        .map_err(|e| format!("读取 .kitsune/worktree-setup.json 失败: {e}"))?;
    let cfg: WorktreeSetupConfig = serde_json::from_str(&raw)
        .map_err(|e| format!("解析 .kitsune/worktree-setup.json 失败: {e}"))?;

    let mut copied = Vec::new();
    for rel in &cfg.copy_files {
        let clean_rel = validate_relative_setup_path(repo_root, rel)?;
        let src = repo_root.join(&clean_rel);
        if !src.exists() {
            continue;
        }
        if !src.is_file() {
            return Err(format!(
                "copyFiles 仅支持常规文件（{} 不是文件）",
                clean_rel.to_string_lossy()
            ));
        }
        let dst = wt_dir.join(&clean_rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目标父目录失败 ({}): {e}", clean_rel.to_string_lossy()))?;
        }
        fs::copy(&src, &dst)
            .map_err(|e| format!("复制 setup 文件失败 ({}): {e}", clean_rel.to_string_lossy()))?;
        copied.push(clean_rel.to_string_lossy().replace('\\', "/"));
    }

    for rel in &cfg.symlink_dirs {
        let clean_rel = validate_relative_setup_path(repo_root, rel)?;
        let src = repo_root.join(&clean_rel);
        if !src.is_dir() {
            continue;
        }
        let dst = wt_dir.join(&clean_rel);
        if dst.exists() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目标目录父路径失败: {e}"))?;
        }
        #[cfg(unix)]
        let sym_res = std::os::unix::fs::symlink(&src, &dst);
        #[cfg(windows)]
        let sym_res = std::os::windows::fs::symlink_dir(&src, &dst);
        if sym_res.is_ok() {
            copied.push(format!("{}/", clean_rel.to_string_lossy().replace('\\', "/")));
        }
    }

    Ok(copied)
}

pub fn prepare_subagent_worktree(cwd: &str, subagent_id: &str) -> Result<WorktreeHandle, String> {
    let base = default_worktrees_base_dir()?;
    prepare_subagent_worktree_in(&base, cwd, subagent_id)
}

pub fn prepare_subagent_worktree_in(
    base_dir: &Path,
    cwd: &str,
    subagent_id: &str,
) -> Result<WorktreeHandle, String> {
    let (repo_canon, repo_str, base_commit) = resolve_repo_and_head(cwd)?;
    let repo_hash = sha256_hex12(&normalize_repo_key(&repo_canon));
    let safe_id = sanitize_id(subagent_id);
    let branch = format!("kitsune/subagent/{}", short_branch_suffix(subagent_id));
    let wt_dir = base_dir.join(&repo_hash).join(&safe_id);

    if wt_dir.exists() {
        return Err(format!("目标 worktree 目录已存在: {}", wt_dir.display()));
    }
    if let Some(parent) = wt_dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建 worktree 宿主目录失败: {e}"))?;
    }

    let wt_path_raw = clean_path_str(&wt_dir);
    run_git(
        &repo_str,
        &["worktree", "add", "-b", &branch, &wt_path_raw, &base_commit],
    )
    .map_err(|e| format!("创建 Git Worktree 失败: {e}"))?;

    let wt_canon = fs::canonicalize(&wt_dir).unwrap_or_else(|_| wt_dir.clone());
    let worktree_path = clean_path_str(&wt_canon);

    let setup_copied = match apply_worktree_setup(&repo_canon, &wt_canon) {
        Ok(list) => list,
        Err(e) => {
            // 安全配置不合法：立即回滚已创建的 worktree 与分支，不留残余
            let _ = run_git(&repo_str, &["worktree", "remove", "--force", &worktree_path]);
            let _ = run_git(&repo_str, &["worktree", "prune"]);
            let _ = run_git(&repo_str, &["branch", "-D", &branch]);
            return Err(e);
        }
    };

    Ok(WorktreeHandle {
        repo_root: repo_str,
        worktree_path,
        branch,
        base_commit,
        setup_copied,
    })
}

fn parse_porcelain_paths(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        if line.len() < 4 {
            continue;
        }
        let code = &line[..2];
        let mut path = line[3..].trim();
        if let Some((_, rhs)) = path.split_once(" -> ") {
            path = rhs.trim();
        }
        if !path.is_empty() {
            out.push((code.to_string(), path.to_string()));
        }
    }
    out
}

fn format_untracked_file_diff(wt_root: &Path, rel_path: &str) -> String {
    let full = wt_root.join(rel_path);
    let Ok(bytes) = fs::read(&full) else {
        return String::new();
    };
    if bytes.contains(&0) {
        return format!(
            "diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\nBinary files /dev/null and b/{rel_path} differ\n"
        );
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut out = format!(
        "diff --git a/{rel_path} b/{rel_path}\nnew file mode 100644\n--- /dev/null\n+++ b/{rel_path}\n"
    );
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        out.push_str("@@ -0,0 +0,0 @@\n");
    } else {
        out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
        for l in lines {
            out.push('+');
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

fn parse_name_status_lines(raw: &str) -> Vec<WorktreeDiffFile> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let mut parts = line.split('\t');
        let Some(status_raw) = parts.next() else {
            continue;
        };
        let path_part = parts.next_back().unwrap_or("").trim();
        if path_part.is_empty() {
            continue;
        }
        let status = match status_raw.chars().next() {
            Some('A') => "added",
            Some('D') => "deleted",
            Some('R') | Some('C') => "renamed",
            _ => "modified",
        };
        out.push(WorktreeDiffFile {
            path: path_part.to_string(),
            status: status.to_string(),
        });
    }
    out
}

/// 审阅子代理 Worktree 相对于基线提交的全部变更（含已提交 + 工作区未提交与未跟踪新文件）。
pub fn inspect_worktree_diff(
    subagent_id: &str,
    repo_root: &str,
    worktree_path: &str,
    branch: &str,
    base_commit: &str,
    merged: bool,
    cleaned: bool,
) -> Result<WorktreeDiffReport, String> {
    let wt_exists = Path::new(worktree_path).is_dir();
    if wt_exists {
        let status_raw = run_git(worktree_path, &["status", "--porcelain=v1", "-uall"])?;
        let porcelain = parse_porcelain_paths(&status_raw);
        let dirty_files: Vec<String> = porcelain.iter().map(|(_, p)| p.clone()).collect();
        let has_uncommitted_changes = !dirty_files.is_empty();

        let current_head = run_git(worktree_path, &["rev-parse", "HEAD"])
            .unwrap_or_else(|_| base_commit.to_string())
            .trim()
            .to_string();

        let mut file_map: BTreeMap<String, String> = BTreeMap::new();
        if let Ok(ns) = run_git(worktree_path, &["diff", "--name-status", base_commit]) {
            for f in parse_name_status_lines(&ns) {
                file_map.insert(f.path, f.status);
            }
        }

        let mut patch = run_git(worktree_path, &["diff", base_commit]).unwrap_or_default();
        let wt_root = Path::new(worktree_path);
        for (code, rel) in &porcelain {
            if code == "??" {
                file_map.insert(rel.clone(), "added".to_string());
                if !patch.is_empty() && !patch.ends_with('\n') {
                    patch.push('\n');
                }
                patch.push_str(&format_untracked_file_diff(wt_root, rel));
            } else {
                file_map.entry(rel.clone()).or_insert_with(|| match code.trim() {
                    "D" => "deleted".to_string(),
                    "A" => "added".to_string(),
                    _ => "modified".to_string(),
                });
            }
        }

        let changed_files = file_map
            .into_iter()
            .map(|(path, status)| WorktreeDiffFile { path, status })
            .collect();

        return Ok(WorktreeDiffReport {
            subagent_id: subagent_id.to_string(),
            repo_root: repo_root.to_string(),
            worktree_path: worktree_path.to_string(),
            branch: branch.to_string(),
            base_commit: base_commit.to_string(),
            current_head,
            changed_files,
            patch,
            has_uncommitted_changes,
            dirty_files,
            merged,
            cleaned,
        });
    }

    // Worktree 已清理但分支仍在仓库时，退回分支与基线比较
    let range = format!("{base_commit}..{branch}");
    let current_head = run_git(repo_root, &["rev-parse", branch])
        .unwrap_or_else(|_| base_commit.to_string())
        .trim()
        .to_string();
    let ns = run_git(repo_root, &["diff", "--name-status", &range]).unwrap_or_default();
    let patch = run_git(repo_root, &["diff", &range]).unwrap_or_default();
    Ok(WorktreeDiffReport {
        subagent_id: subagent_id.to_string(),
        repo_root: repo_root.to_string(),
        worktree_path: worktree_path.to_string(),
        branch: branch.to_string(),
        base_commit: base_commit.to_string(),
        current_head,
        changed_files: parse_name_status_lines(&ns),
        patch,
        has_uncommitted_changes: false,
        dirty_files: Vec::new(),
        merged,
        cleaned,
    })
}

fn ensure_worktree_git_identity(cwd: &str) -> Vec<(String, String)> {
    let has_name = run_git(cwd, &["config", "user.name"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let has_email = run_git(cwd, &["config", "user.email"])
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let mut extra = Vec::new();
    if !has_name {
        extra.push(("user.name".to_string(), "Pi Kitsune".to_string()));
    }
    if !has_email {
        extra.push(("user.email".to_string(), "kitsune@local".to_string()));
    }
    extra
}

fn run_git_with_identity(cwd: &str, args: &[&str]) -> Result<String, String> {
    let extras = ensure_worktree_git_identity(cwd);
    if extras.is_empty() {
        return run_git(cwd, args);
    }
    let mut full: Vec<String> = Vec::with_capacity(extras.len() * 2 + args.len());
    for (k, v) in extras {
        full.push("-c".to_string());
        full.push(format!("{k}={v}"));
    }
    for a in args {
        full.push((*a).to_string());
    }
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    run_git(cwd, &refs)
}

fn git_has_changes(cwd: &str) -> Result<Vec<String>, String> {
    let raw = run_git(cwd, &["status", "--porcelain=v1"])?;
    Ok(parse_porcelain_paths(&raw).into_iter().map(|(_, p)| p).collect())
}

fn collect_conflict_files(repo_root: &str) -> Vec<String> {
    run_git(repo_root, &["diff", "--name-only", "--diff-filter=U"])
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 检查主工作区干净状态并自动快照 worktree 变更，再执行 `--no-ff` 合并；遇冲突自动中止。
pub fn merge_subagent_worktree(
    subagent_id: &str,
    repo_root: &str,
    worktree_path: &str,
    branch: &str,
    commit_message: Option<&str>,
) -> Result<WorktreeMergeResult, String> {
    let main_dirty = git_has_changes(repo_root)?;
    if !main_dirty.is_empty() {
        return Err(format!(
            "主工作区存在未提交改动（{}），为防止覆盖您的现场更改，请先提交或暂存后再合并子代理分支。",
            main_dirty.join(", ")
        ));
    }

    if Path::new(worktree_path).is_dir() {
        let wt_dirty = git_has_changes(worktree_path)?;
        if !wt_dirty.is_empty() {
            run_git(worktree_path, &["add", "-A"])
                .map_err(|e| format!("暂存 worktree 改动失败: {e}"))?;
            let snapshot_msg = commit_message
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("kitsune: subagent {subagent_id} changes"));
            run_git_with_identity(worktree_path, &["commit", "-m", &snapshot_msg])
                .map_err(|e| format!("提交 worktree 快照失败: {e}"))?;
        }
    }

    let target_branch = run_git(repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .unwrap_or_else(|_| "HEAD".to_string())
        .trim()
        .to_string();

    let merge_msg = commit_message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("Merge subagent {subagent_id} ({branch})"));

    match run_git_with_identity(repo_root, &["merge", "--no-ff", "-m", &merge_msg, branch]) {
        Ok(_) => {
            let merged_commit = run_git(repo_root, &["rev-parse", "HEAD"])
                .unwrap_or_default()
                .trim()
                .to_string();
            Ok(WorktreeMergeResult {
                subagent_id: subagent_id.to_string(),
                repo_root: repo_root.to_string(),
                branch: branch.to_string(),
                target_branch: target_branch.clone(),
                merged_commit,
                conflicted: false,
                conflict_files: Vec::new(),
                message: format!("已安全合并分支 {branch} 至 {target_branch}"),
            })
        }
        Err(merge_err) => {
            let conflict_files = collect_conflict_files(repo_root);
            let _ = run_git(repo_root, &["merge", "--abort"]);
            if !conflict_files.is_empty() {
                return Ok(WorktreeMergeResult {
                    subagent_id: subagent_id.to_string(),
                    repo_root: repo_root.to_string(),
                    branch: branch.to_string(),
                    target_branch,
                    merged_commit: String::new(),
                    conflicted: true,
                    conflict_files: conflict_files.clone(),
                    message: format!(
                        "合并 {branch} 时发生冲突并已安全中止，冲突文件：{}",
                        conflict_files.join(", ")
                    ),
                });
            }
            Err(format!("合并分支 {branch} 失败（已回滚）：{merge_err}"))
        }
    }
}

pub fn cleanup_subagent_worktree(
    subagent_id: &str,
    repo_root: &str,
    worktree_path: &str,
    branch: &str,
    force: bool,
) -> Result<WorktreeCleanupResult, String> {
    let wt_dir = Path::new(worktree_path);
    let mut removed = false;
    if wt_dir.exists() {
        let wt_str = clean_path_str(wt_dir);
        let res = if force {
            run_git(repo_root, &["worktree", "remove", "--force", &wt_str])
        } else {
            run_git(repo_root, &["worktree", "remove", &wt_str])
        };
        res.map_err(|e| format!("移除 worktree 失败（若有未合并/未提交改动可勾选强制清理）: {e}"))?;
        removed = true;
    }
    let _ = run_git(repo_root, &["worktree", "prune"]);

    let branch_exists = run_git(repo_root, &["rev-parse", "--verify", branch]).is_ok();
    let mut branch_deleted = false;
    if branch_exists {
        let del_flag = if force { "-D" } else { "-d" };
        match run_git(repo_root, &["branch", del_flag, branch]) {
            Ok(_) => branch_deleted = true,
            Err(e) => {
                if !force {
                    return Err(format!(
                        "Worktree 目录已清理，但分支 {branch} 尚有未合并提交，无法安全删除（可启用强制清理）：{e}"
                    ));
                }
                return Err(format!("删除分支 {branch} 失败: {e}"));
            }
        }
    }

    Ok(WorktreeCleanupResult {
        subagent_id: subagent_id.to_string(),
        branch: branch.to_string(),
        worktree_path: worktree_path.to_string(),
        branch_deleted,
        removed,
        message: "Worktree 隔离环境已清理".to_string(),
    })
}

/// 在 Windows 上补充检测当前进程 `git` 调用是否安全无副作用导出（测试用辅助）。
#[cfg(test)]
fn init_test_repo(dir: &Path) {
    let cwd = clean_path_str(dir);
    run_git(&cwd, &["init"]).expect("git init");
    run_git(&cwd, &["config", "user.name", "Test User"]).expect("git user.name");
    run_git(&cwd, &["config", "user.email", "test@local"]).expect("git user.email");
    fs::write(dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&cwd, &["add", "."]).expect("git add");
    run_git(&cwd, &["commit", "-m", "init"]).expect("git commit");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::write_lease::{global_write_leases, LeaseHolder};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestTempDir(PathBuf);
    impl TestTempDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn tempdir() -> Result<TestTempDir, String> {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kitsune-wt-test-{}-{}",
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).map_err(|e| format!("create tempdir failed: {e}"))?;
        Ok(TestTempDir(dir))
    }

    #[test]
    fn non_repo_and_empty_repo_return_clear_errors() {
        let non_repo = tempdir().expect("tmp");
        let base = tempdir().expect("base");
        let err1 = prepare_subagent_worktree_in(
            base.path(),
            &clean_path_str(non_repo.path()),
            "sa_test_1",
        )
        .unwrap_err();
        assert!(err1.contains("不是有效的 Git 仓库"), "got: {err1}");

        let empty_repo = tempdir().expect("empty");
        let empty_cwd = clean_path_str(empty_repo.path());
        run_git(&empty_cwd, &["init"]).expect("init");
        let err2 = prepare_subagent_worktree_in(base.path(), &empty_cwd, "sa_test_2")
            .unwrap_err();
        assert!(err2.contains("HEAD"), "got: {err2}");
    }

    #[test]
    fn setup_copies_allowed_relative_files_and_rejects_traversal() {
        let repo = tempdir().expect("repo");
        let base = tempdir().expect("base");
        init_test_repo(repo.path());
        fs::write(repo.path().join(".env.local"), "SECRET=demo\n").expect("env");
        fs::create_dir_all(repo.path().join(".kitsune")).expect("kitsune dir");
        fs::write(
            repo.path().join(".kitsune").join("worktree-setup.json"),
            r#"{"copyFiles":[".env.local"]}"#,
        )
        .expect("setup json");

        let handle = prepare_subagent_worktree_in(
            base.path(),
            &clean_path_str(repo.path()),
            "sa_setup_ok",
        )
        .expect("prepare ok");
        assert!(handle.setup_copied.contains(&".env.local".to_string()));
        assert_eq!(
            fs::read_to_string(Path::new(&handle.worktree_path).join(".env.local")).unwrap(),
            "SECRET=demo\n"
        );
        cleanup_subagent_worktree(
            "sa_setup_ok",
            &handle.repo_root,
            &handle.worktree_path,
            &handle.branch,
            true,
        )
        .expect("cleanup ok");

        // 注入越界相对路径 `../outside.txt`，必须被拦截且回滚不留 worktree
        fs::write(
            repo.path().join(".kitsune").join("worktree-setup.json"),
            r#"{"copyFiles":["../outside.txt"]}"#,
        )
        .expect("bad setup json");
        let err = prepare_subagent_worktree_in(
            base.path(),
            &clean_path_str(repo.path()),
            "sa_setup_bad",
        )
        .unwrap_err();
        assert!(err.contains("越界") || err.contains(".."), "got: {err}");
    }

    #[test]
    fn concurrent_worktrees_acquire_independent_leases_diff_merge_and_abort_conflict() {
        let repo = tempdir().expect("repo");
        let base = tempdir().expect("base");
        init_test_repo(repo.path());
        let repo_cwd = clean_path_str(repo.path());

        let wt1 = prepare_subagent_worktree_in(base.path(), &repo_cwd, "sa_worker_1").expect("wt1");
        let wt2 = prepare_subagent_worktree_in(base.path(), &repo_cwd, "sa_worker_2").expect("wt2");

        // 主会话 + wt1 + wt2 必须能同时拿到各自工作区写租约，互不阻塞
        let main_lease = global_write_leases()
            .try_acquire(
                &repo_cwd,
                LeaseHolder::UserPrimary {
                    session_id: "main".into(),
                    label: "Main".into(),
                },
            )
            .expect("main lease");
        let l1 = global_write_leases()
            .try_acquire(
                &wt1.worktree_path,
                LeaseHolder::BridgeExecute {
                    owner_session_id: "main".into(),
                    call_id: "c1".into(),
                    target_session_id: "sa_worker_1".into(),
                    label: "W1".into(),
                },
            )
            .expect("wt1 lease");
        let l2 = global_write_leases()
            .try_acquire(
                &wt2.worktree_path,
                LeaseHolder::BridgeExecute {
                    owner_session_id: "main".into(),
                    call_id: "c2".into(),
                    target_session_id: "sa_worker_2".into(),
                    label: "W2".into(),
                },
            )
            .expect("wt2 lease");
        drop(main_lease);
        drop(l1);
        drop(l2);

        // wt1 新增文件 a.txt；wt2 改 README.md
        fs::write(Path::new(&wt1.worktree_path).join("a.txt"), "from wt1\n").expect("a.txt");
        let diff1 = inspect_worktree_diff(
            "sa_worker_1",
            &wt1.repo_root,
            &wt1.worktree_path,
            &wt1.branch,
            &wt1.base_commit,
            false,
            false,
        )
        .expect("diff1");
        assert!(diff1.patch.contains("+from wt1"));
        assert!(diff1.has_uncommitted_changes);

        // 脏主工作区必须拒绝合并
        fs::write(repo.path().join("README.md"), "dirty main\n").expect("dirty main");
        let dirty_err = merge_subagent_worktree(
            "sa_worker_1",
            &wt1.repo_root,
            &wt1.worktree_path,
            &wt1.branch,
            None,
        )
        .unwrap_err();
        assert!(dirty_err.contains("未提交改动"), "got: {dirty_err}");
        // 提交主工作区修改 "main version" 到 README.md，后续用来触发 wt2 的冲突测试
        run_git(&repo_cwd, &["add", "README.md"]).expect("add main readme");
        run_git(&repo_cwd, &["commit", "-m", "main edit"]).expect("commit main");

        // 合入 wt1（新增 a.txt，无冲突）
        let m1 = merge_subagent_worktree(
            "sa_worker_1",
            &wt1.repo_root,
            &wt1.worktree_path,
            &wt1.branch,
            None,
        )
        .expect("merge wt1");
        assert!(!m1.conflicted);
        assert!(repo.path().join("a.txt").is_file());

        cleanup_subagent_worktree(
            "sa_worker_1",
            &wt1.repo_root,
            &wt1.worktree_path,
            &wt1.branch,
            false,
        )
        .expect("cleanup wt1 after merge");

        // wt2 修改同一个 README.md，触发合并冲突 -> 必须中止且列出 README.md，主区保持干净
        fs::write(Path::new(&wt2.worktree_path).join("README.md"), "wt2 version\n").expect("wt2 readme");
        let m2 = merge_subagent_worktree(
            "sa_worker_2",
            &wt2.repo_root,
            &wt2.worktree_path,
            &wt2.branch,
            None,
        )
        .expect("merge conflict structured result");
        assert!(m2.conflicted);
        assert!(m2.conflict_files.contains(&"README.md".to_string()));
        assert!(git_has_changes(&repo_cwd).unwrap().is_empty());

        cleanup_subagent_worktree(
            "sa_worker_2",
            &wt2.repo_root,
            &wt2.worktree_path,
            &wt2.branch,
            true,
        )
        .expect("force cleanup wt2");
    }
}
