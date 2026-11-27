//! 统一工作区写租约仲裁器 (`WorkspaceWriteLease`) 与委派交互中枢 (`DelegatedInteractionHub`):
//! - 跨单聊主会话 (`UserPrimary`)、桥接可写委派 (`BridgeExecute`) 与群聊单点可写 (`RoomSingleWrite`)
//!   按规范化后的工作区路径 (`cwd`) 强制互斥，同一工作区任意时刻最多 1 个写入者；
//! - 不同 Git Worktree 目录拥有独立规范化路径，天然允许并发写；
//! - 支持主会话到子 `BridgeExecute` 的临时租约转移（子守卫 Drop 时自动归还父会话）；
//! - 维护在途委派审批/提问计数（基于 `tokio::sync::watch`，零丢唤醒），支撑暂停净超时与父取消级联拒批。

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use tokio::sync::watch;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 规范化工作区路径作为写租约键：
/// - 优先 `fs::canonicalize` 消解符号链接与 `..`；
/// - 剥离 Windows `\\?\` 前缀、统一 `/` 分隔符、去末尾 `/`；
/// - Windows 下转小写，防止 `C:\Foo` 与 `c:/foo/` 误判为不同目录；
/// - 不同 Git Worktree 对应不同目录路径，互不冲突。
pub fn normalize_cwd(cwd: &str) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let resolved: PathBuf = std::fs::canonicalize(Path::new(trimmed))
        .unwrap_or_else(|_| PathBuf::from(trimmed));
    let mut s = resolved.to_string_lossy().to_string();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!("//{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    }
    s = s.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        // 保留 Windows 盘符根目录如 "C:/"
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    if cfg!(windows) {
        s = s.to_ascii_lowercase();
    }
    s
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LeaseHolder {
    #[serde(rename_all = "camelCase")]
    UserPrimary { session_id: String, label: String },
    #[serde(rename_all = "camelCase")]
    BridgeExecute {
        owner_session_id: String,
        call_id: String,
        target_session_id: String,
        label: String,
    },
    #[serde(rename_all = "camelCase")]
    RoomSingleWrite {
        room_id: String,
        member_id: String,
        worker_session_id: String,
        label: String,
    },
}

impl LeaseHolder {
    pub fn label(&self) -> &str {
        match self {
            Self::UserPrimary { label, .. }
            | Self::BridgeExecute { label, .. }
            | Self::RoomSingleWrite { label, .. } => label,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaseSnapshot {
    pub norm_cwd: String,
    pub cwd: String,
    pub holder: LeaseHolder,
    pub acquired_at: u64,
}

#[derive(Debug, Clone)]
struct LeaseEntry {
    lease_id: u64,
    norm_cwd: String,
    cwd: String,
    holder: LeaseHolder,
    acquired_at: u64,
    suspended_parent: Option<Box<LeaseEntry>>,
}

impl LeaseEntry {
    fn snapshot(&self) -> LeaseSnapshot {
        LeaseSnapshot {
            norm_cwd: self.norm_cwd.clone(),
            cwd: self.cwd.clone(),
            holder: self.holder.clone(),
            acquired_at: self.acquired_at,
        }
    }
}

/// RAII 写租约守卫：作用域结束或任务取消/Panic 时自动释放或归还父会话租约。
pub struct WriteLeaseGuard {
    arbiter: &'static WorkspaceWriteLease,
    norm_cwd: String,
    lease_id: u64,
}

impl Drop for WriteLeaseGuard {
    fn drop(&mut self) {
        self.arbiter.release_guard(&self.norm_cwd, self.lease_id);
    }
}

/// 可用于单测的实例级守卫（避免测试间污染全局单例）。
#[cfg(test)]
struct LocalWriteLeaseGuard<'a> {
    arbiter: &'a WorkspaceWriteLease,
    norm_cwd: String,
    lease_id: u64,
}

#[cfg(test)]
impl Drop for LocalWriteLeaseGuard<'_> {
    fn drop(&mut self) {
        self.arbiter.release_guard(&self.norm_cwd, self.lease_id);
    }
}

pub struct WorkspaceWriteLease {
    leases: Mutex<HashMap<String, LeaseEntry>>,
    next_id: AtomicU64,
    app: RwLock<Option<AppHandle>>,
}

impl WorkspaceWriteLease {
    pub fn new() -> Self {
        Self {
            leases: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            app: RwLock::new(None),
        }
    }

    pub fn set_app_handle(&self, app: AppHandle) {
        if let Ok(mut g) = self.app.write() {
            *g = Some(app);
        }
    }

    fn emit_changed(&self, snapshots: Vec<LeaseSnapshot>) {
        if let Ok(g) = self.app.read() {
            if let Some(ref app) = *g {
                let _ = app.emit("write_lease_changed", json!({ "leases": snapshots }));
            }
        }
    }

    pub fn list_all(&self) -> Vec<LeaseSnapshot> {
        let Ok(g) = self.leases.lock() else {
            return Vec::new();
        };
        let mut out: Vec<LeaseSnapshot> = g.values().map(LeaseEntry::snapshot).collect();
        out.sort_by(|a, b| a.acquired_at.cmp(&b.acquired_at));
        out
    }

    fn try_acquire_inner(
        &self,
        cwd: &str,
        holder: LeaseHolder,
    ) -> Result<(String, u64, Vec<LeaseSnapshot>), String> {
        let norm_cwd = normalize_cwd(cwd);
        if norm_cwd.is_empty() {
            return Err("工作区路径为空，无法获取写租约".into());
        }
        let mut g = self
            .leases
            .lock()
            .map_err(|_| "写租约锁异常".to_string())?;
        if let Some(existing) = g.get(&norm_cwd) {
            return Err(format!(
                "工作区写租约正被「{}」占用，禁止并发写入同一目录（可等待对方完成或切换到独立 Git Worktree）",
                existing.holder.label()
            ));
        }
        let lease_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        g.insert(
            norm_cwd.clone(),
            LeaseEntry {
                lease_id,
                norm_cwd: norm_cwd.clone(),
                cwd: cwd.to_string(),
                holder,
                acquired_at: now_ms(),
                suspended_parent: None,
            },
        );
        let snaps: Vec<LeaseSnapshot> = g.values().map(LeaseEntry::snapshot).collect();
        Ok((norm_cwd, lease_id, snaps))
    }

    /// 尝试独占获取指定 `cwd` 的工作区写租约（用于群聊单点写等独立入口）。
    pub fn try_acquire(&'static self, cwd: &str, holder: LeaseHolder) -> Result<WriteLeaseGuard, String> {
        let (norm_cwd, lease_id, snaps) = self.try_acquire_inner(cwd, holder)?;
        self.emit_changed(snaps);
        Ok(WriteLeaseGuard {
            arbiter: self,
            norm_cwd,
            lease_id,
        })
    }

    fn acquire_or_transfer_inner(
        &self,
        cwd: &str,
        owner_session_id: &str,
        child_holder: LeaseHolder,
    ) -> Result<(String, u64, Vec<LeaseSnapshot>), String> {
        let norm_cwd = normalize_cwd(cwd);
        if norm_cwd.is_empty() {
            return Err("工作区路径为空，无法获取写租约".into());
        }
        let mut g = self
            .leases
            .lock()
            .map_err(|_| "写租约锁异常".to_string())?;
        let suspended_parent = if let Some(existing) = g.get(&norm_cwd) {
            match &existing.holder {
                LeaseHolder::UserPrimary { session_id, .. } if session_id == owner_session_id => {
                    // 父主会话合法移交写租约给其子 execute 委派，子任务结束时自动归还
                    g.remove(&norm_cwd).map(Box::new)
                }
                _ => {
                    return Err(format!(
                        "工作区写租约正被「{}」占用，禁止并发执行可写委派（可等待对方完成或切换到独立 Git Worktree）",
                        existing.holder.label()
                    ));
                }
            }
        } else {
            None
        };

        let lease_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        g.insert(
            norm_cwd.clone(),
            LeaseEntry {
                lease_id,
                norm_cwd: norm_cwd.clone(),
                cwd: cwd.to_string(),
                holder: child_holder,
                acquired_at: now_ms(),
                suspended_parent,
            },
        );
        let snaps: Vec<LeaseSnapshot> = g.values().map(LeaseEntry::snapshot).collect();
        Ok((norm_cwd, lease_id, snaps))
    }

    /// 为桥接可写委派 (`BridgeExecute`) 获取写租约；若同目录正由其父主会话持有，则临时移交并在 Drop 时归还。
    pub fn acquire_or_transfer_from_parent(
        &'static self,
        cwd: &str,
        owner_session_id: &str,
        child_holder: LeaseHolder,
    ) -> Result<WriteLeaseGuard, String> {
        let (norm_cwd, lease_id, snaps) =
            self.acquire_or_transfer_inner(cwd, owner_session_id, child_holder)?;
        self.emit_changed(snaps);
        Ok(WriteLeaseGuard {
            arbiter: self,
            norm_cwd,
            lease_id,
        })
    }

    /// 为单聊主会话 (`UserPrimary`) 在发送可写轮次时登记写租约；轮次终态/中止/关停自动释放。
    pub fn acquire_manual_for_primary(
        &self,
        cwd: &str,
        session_id: &str,
        label: String,
    ) -> Result<(), String> {
        let norm_cwd = normalize_cwd(cwd);
        if norm_cwd.is_empty() {
            return Ok(());
        }
        let snaps = {
            let mut g = self
                .leases
                .lock()
                .map_err(|_| "写租约锁异常".to_string())?;
            if let Some(existing) = g.get(&norm_cwd) {
                match &existing.holder {
                    LeaseHolder::UserPrimary { session_id: sid, .. } if sid == session_id => {
                        return Ok(());
                    }
                    _ => {
                        return Err(format!(
                            "当前项目目录的写租约正被「{}」占用，请等待其完成、中止对方任务，或将本会话切至只读/规划模式后再发消息。",
                            existing.holder.label()
                        ));
                    }
                }
            }
            let lease_id = self.next_id.fetch_add(1, Ordering::Relaxed);
            g.insert(
                norm_cwd.clone(),
                LeaseEntry {
                    lease_id,
                    norm_cwd,
                    cwd: cwd.to_string(),
                    holder: LeaseHolder::UserPrimary {
                        session_id: session_id.to_string(),
                        label,
                    },
                    acquired_at: now_ms(),
                    suspended_parent: None,
                },
            );
            g.values().map(LeaseEntry::snapshot).collect::<Vec<_>>()
        };
        self.emit_changed(snaps);
        Ok(())
    }

    /// 释放指定主会话持有的写租约（同时清理挂在子 `BridgeExecute` 上的已结束父租约，防死复活）。
    pub fn release_for_session(&self, session_id: &str) {
        let changed_snaps = {
            let Ok(mut g) = self.leases.lock() else {
                return;
            };
            let mut changed = false;
            g.retain(|_, entry| {
                if let LeaseHolder::UserPrimary { session_id: sid, .. } = &entry.holder {
                    if sid == session_id {
                        changed = true;
                        return false;
                    }
                }
                true
            });
            for entry in g.values_mut() {
                let clear_parent = matches!(
                    entry.suspended_parent.as_deref().map(|p| &p.holder),
                    Some(LeaseHolder::UserPrimary { session_id: sid, .. }) if sid == session_id
                );
                if clear_parent {
                    entry.suspended_parent = None;
                }
            }
            if changed {
                Some(g.values().map(LeaseEntry::snapshot).collect::<Vec<_>>())
            } else {
                None
            }
        };
        if let Some(snaps) = changed_snaps {
            self.emit_changed(snaps);
        }
    }

    fn release_guard(&self, norm_cwd: &str, lease_id: u64) {
        let changed_snaps = {
            let Ok(mut g) = self.leases.lock() else {
                return;
            };
            let should_act = g
                .get(norm_cwd)
                .map(|e| e.lease_id == lease_id)
                .unwrap_or(false);
            if !should_act {
                return;
            }
            if let Some(removed) = g.remove(norm_cwd) {
                if let Some(parent) = removed.suspended_parent {
                    g.insert(norm_cwd.to_string(), *parent);
                }
            }
            Some(g.values().map(LeaseEntry::snapshot).collect::<Vec<_>>())
        };
        if let Some(snaps) = changed_snaps {
            self.emit_changed(snaps);
        }
    }
}

pub fn global_write_leases() -> &'static WorkspaceWriteLease {
    static INSTANCE: OnceLock<WorkspaceWriteLease> = OnceLock::new();
    INSTANCE.get_or_init(WorkspaceWriteLease::new)
}

#[tauri::command]
pub fn list_write_leases() -> Vec<LeaseSnapshot> {
    global_write_leases().list_all()
}

// ---------------------------------------------------------------------------
// 委派交互中枢 (DelegatedInteractionHub): 支撑暂停净超时与父取消级联自动拒批
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelegatedKind {
    Permission,
    UserPrompt,
}

#[derive(Debug, Clone)]
struct PendingDelegated {
    request_id: String,
    kind: DelegatedKind,
}

struct SessionPendingState {
    items: Vec<PendingDelegated>,
    tx: watch::Sender<usize>,
}

pub struct DelegatedInteractionHub {
    sessions: Mutex<HashMap<String, SessionPendingState>>,
}

impl DelegatedInteractionHub {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// 订阅指定 Worker 的在途待审批数量变化（零丢唤醒，用于暂停/恢复净执行超时）。
    pub fn subscribe_pending_count(&self, target_session_id: &str) -> watch::Receiver<usize> {
        let mut g = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let entry = g
            .entry(target_session_id.to_string())
            .or_insert_with(|| SessionPendingState {
                items: Vec::new(),
                tx: watch::channel(0).0,
            });
        entry.tx.subscribe()
    }

    /// 登记一条新发出的委派审批或提问请求。
    pub fn register(&self, target_session_id: &str, request_id: String, kind: DelegatedKind) {
        let mut g = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let entry = g
            .entry(target_session_id.to_string())
            .or_insert_with(|| SessionPendingState {
                items: Vec::new(),
                tx: watch::channel(0).0,
            });
        if !entry.items.iter().any(|x| x.request_id == request_id) {
            entry.items.push(PendingDelegated { request_id, kind });
            let _ = entry.tx.send(entry.items.len());
        }
    }

    /// 标记指定请求已由用户处理完毕；返回 `true` 表示确实属于在途委派交互。
    pub fn mark_resolved(&self, target_session_id: &str, request_id: &str) -> bool {
        let mut g = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = g.get_mut(target_session_id) else {
            return false;
        };
        let before = entry.items.len();
        entry.items.retain(|x| x.request_id != request_id);
        let removed = entry.items.len() < before;
        if removed {
            let _ = entry.tx.send(entry.items.len());
        }
        removed
    }

    /// 取出并清空某 Worker 的全部在途待审批项（用于父取消/超时级联自动拒批与清理）。
    pub fn take_all_for_session(&self, target_session_id: &str) -> Vec<(String, DelegatedKind)> {
        let mut g = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = g.get_mut(target_session_id) else {
            return Vec::new();
        };
        let drained: Vec<(String, DelegatedKind)> = entry
            .items
            .drain(..)
            .map(|x| (x.request_id, x.kind))
            .collect();
        let _ = entry.tx.send(0);
        if drained.is_empty() {
            g.remove(target_session_id);
        }
        drained
    }

    pub fn cleanup_session(&self, target_session_id: &str) {
        if let Ok(mut g) = self.sessions.lock() {
            if let Some(entry) = g.remove(target_session_id) {
                let _ = entry.tx.send(0);
            }
        }
    }
}

pub fn global_delegated_hub() -> &'static DelegatedInteractionHub {
    static INSTANCE: OnceLock<DelegatedInteractionHub> = OnceLock::new();
    INSTANCE.get_or_init(DelegatedInteractionHub::new)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acquire_local<'a>(
        arb: &'a WorkspaceWriteLease,
        cwd: &str,
        holder: LeaseHolder,
    ) -> Result<LocalWriteLeaseGuard<'a>, String> {
        let (norm_cwd, lease_id, _) = arb.try_acquire_inner(cwd, holder)?;
        Ok(LocalWriteLeaseGuard {
            arbiter: arb,
            norm_cwd,
            lease_id,
        })
    }

    fn transfer_local<'a>(
        arb: &'a WorkspaceWriteLease,
        cwd: &str,
        owner_sid: &str,
        child: LeaseHolder,
    ) -> Result<LocalWriteLeaseGuard<'a>, String> {
        let (norm_cwd, lease_id, _) = arb.acquire_or_transfer_inner(cwd, owner_sid, child)?;
        Ok(LocalWriteLeaseGuard {
            arbiter: arb,
            norm_cwd,
            lease_id,
        })
    }

    #[test]
    fn enforces_same_cwd_conflict_and_allows_distinct_worktrees() {
        let arb = WorkspaceWriteLease::new();
        let dir_a = std::env::temp_dir().join(format!("kitsune-wl-a-{}", std::process::id()));
        let dir_b = std::env::temp_dir().join(format!("kitsune-wl-b-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir_a);
        let _ = std::fs::create_dir_all(&dir_b);
        let a_str = dir_a.to_string_lossy().to_string();
        let b_str = dir_b.to_string_lossy().to_string();

        // 1. 主会话获取目录 A 写租约
        arb.acquire_manual_for_primary(&a_str, "sess_1", "单聊 · Claude".into())
            .unwrap();

        // 2. 另一单聊 / 群聊抢占同一目录 A → 拒绝
        let err1 = arb
            .acquire_manual_for_primary(&a_str, "sess_2", "单聊 · Codex".into())
            .unwrap_err();
        assert!(err1.contains("单聊 · Claude"));

        let err2 = acquire_local(
            &arb,
            &a_str,
            LeaseHolder::RoomSingleWrite {
                room_id: "r1".into(),
                member_id: "m1".into(),
                worker_session_id: "ws1".into(),
                label: "群聊 · Pi".into(),
            },
        )
        .err()
        .unwrap();
        assert!(err2.contains("单聊 · Claude"));

        // 3. 不同 Worktree 目录 B 可同时获取写租约
        let _g_b = acquire_local(
            &arb,
            &b_str,
            LeaseHolder::RoomSingleWrite {
                room_id: "r1".into(),
                member_id: "m1".into(),
                worker_session_id: "ws1".into(),
                label: "群聊 · Pi".into(),
            },
        )
        .unwrap();
        assert_eq!(arb.list_all().len(), 2);

        // 4. 主会话释放后，群聊可顺利获取目录 A
        arb.release_for_session("sess_1");
        let g_a = acquire_local(
            &arb,
            &a_str,
            LeaseHolder::RoomSingleWrite {
                room_id: "r1".into(),
                member_id: "m2".into(),
                worker_session_id: "ws2".into(),
                label: "群聊 · Codex".into(),
            },
        )
        .unwrap();
        drop(g_a);
        assert_eq!(arb.list_all().len(), 1);

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[test]
    fn transfers_lease_from_parent_primary_to_bridge_execute_and_restores_on_drop() {
        let arb = WorkspaceWriteLease::new();
        let dir = std::env::temp_dir().join(format!("kitsune-wl-xfer-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let d_str = dir.to_string_lossy().to_string();

        arb.acquire_manual_for_primary(&d_str, "sess_parent", "单聊 · Claude".into())
            .unwrap();

        // 非父会话的 bridge execute 无法抢占
        let err = transfer_local(
            &arb,
            &d_str,
            "sess_other",
            LeaseHolder::BridgeExecute {
                owner_session_id: "sess_other".into(),
                call_id: "bc_bad".into(),
                target_session_id: "w_bad".into(),
                label: "CC → CDX".into(),
            },
        )
        .err()
        .unwrap();
        assert!(err.contains("单聊 · Claude"));

        // 父会话合法移交 → 活跃持有人变为 BridgeExecute
        {
            let _child_guard = transfer_local(
                &arb,
                &d_str,
                "sess_parent",
                LeaseHolder::BridgeExecute {
                    owner_session_id: "sess_parent".into(),
                    call_id: "bc_ok".into(),
                    target_session_id: "w_ok".into(),
                    label: "CC → CDX".into(),
                },
            )
            .unwrap();
            let list = arb.list_all();
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].holder.label(), "CC → CDX");
        }

        // 子守卫 Drop 后自动归还父会话
        let list = arb.list_all();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].holder.label(), "单聊 · Claude");

        // 若父会话在子委派运行期间提前结束，子守卫 Drop 后绝不死复活父租约
        {
            let _child_guard2 = transfer_local(
                &arb,
                &d_str,
                "sess_parent",
                LeaseHolder::BridgeExecute {
                    owner_session_id: "sess_parent".into(),
                    call_id: "bc_ok2".into(),
                    target_session_id: "w_ok2".into(),
                    label: "CC → CDX".into(),
                },
            )
            .unwrap();
            arb.release_for_session("sess_parent");
            assert_eq!(arb.list_all().len(), 1);
        }
        assert!(arb.list_all().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn delegated_hub_tracks_pending_count_and_wakes_waiter_without_race() {
        let hub = DelegatedInteractionHub::new();
        let mut rx = hub.subscribe_pending_count("w_1");
        assert_eq!(*rx.borrow_and_update(), 0);

        hub.register("w_1", "req_1".into(), DelegatedKind::Permission);
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow_and_update(), 1);

        hub.register("w_1", "req_2".into(), DelegatedKind::UserPrompt);
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow_and_update(), 2);

        assert!(hub.mark_resolved("w_1", "req_1"));
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow_and_update(), 1);

        let drained = hub.take_all_for_session("w_1");
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].0, "req_2");
        rx.changed().await.unwrap();
        assert_eq!(*rx.borrow_and_update(), 0);
    }
}
