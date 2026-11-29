//! 两级细粒度锁进程池 (`RuntimePool`)：
//! - 索引层使用短临界区 `std::sync::RwLock<PoolIndex>`，**绝不跨越 `AgentRuntime` 的任意 `.await` 持锁**，
//!   彻底消除现网 Codex `abort` 锁死全池 8 秒的问题；
//! - 全局进程硬上限 `MAX_TOTAL_RUNTIMES = 10` + 角色保护（在途/活跃群聊/活跃 Worker 绝不被 LRU 淘汰）；
//! - 每实例独立 32 字节 CSPRNG Bearer Token，服务端由 Token 反查权威身份、深度与实时策略。

use crate::backends::pi::PiWarmPool;
use crate::backends::{AccessMode, AgentKind, AgentRuntime};
use crate::runtime::event_hub::AgentEventHub;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// 全局同时存活 Agent 进程硬上限（保护桌面端内存）。
pub const MAX_TOTAL_RUNTIMES: usize = 10;
/// 临时桥接 Worker 空闲自动回收时间（4 分钟）。
pub const IDLE_WORKER_TTL: Duration = Duration::from_secs(240);
/// 异步持久子代理待命槽位空闲保留时间（30 分钟，避免多轮协作间隙被 4 分钟回收器误杀）。
pub const SUBAGENT_IDLE_TTL: Duration = Duration::from_secs(1800);

/// 生成 32 字节（64 位十六进制）CSPRNG 高熵实例 Token。
pub fn generate_instance_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_err() {
        // 极端降级路径（理论上 OS CSPRNG 不会失败）
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = ((t >> ((i % 16) * 8)) ^ (i as u128 * 37)) as u8;
        }
    }
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionRole {
    /// 普通单聊主会话
    UserPrimary,
    /// 场景 2a / 2b 桥接或显式召唤子会话
    BridgeWorker {
        owner_session_id: String,
        depth: u8,
        /// 会话身份链（防环按会话链判断，支持同后端不同模型委派）
        session_chain: Vec<String>,
        access_mode: AccessMode,
        /// 异步持久子代理 ID（显式召唤 `summon_agent` 为 `None`）
        subagent_id: Option<String>,
    },
    /// 场景 1 群聊成员会话
    RoomMember {
        room_id: String,
        member_id: String,
    },
}

/// 绑定在每个实例 Bearer Token 上的权威身份与动态策略。
#[derive(Debug, Clone)]
pub struct TokenBinding {
    pub runtime_id: String,
    pub session_id: String,
    pub agent_kind: AgentKind,
    pub cwd: String,
    pub role: SessionRole,
    pub access_mode: AccessMode,
    pub confine_to_cwd: bool,
    pub bridge_enabled: bool,
}

impl TokenBinding {
    pub fn depth(&self) -> u8 {
        match &self.role {
            SessionRole::BridgeWorker { depth, .. } => *depth,
            _ => 0,
        }
    }

    pub fn session_chain(&self) -> Vec<String> {
        match &self.role {
            SessionRole::BridgeWorker { session_chain, .. } => session_chain.clone(),
            _ => vec![self.session_id.clone()],
        }
    }
}

pub struct SessionSlot {
    pub session_id: String,
    pub runtime_id: String,
    pub instance_token: Option<String>,
    pub agent_kind: AgentKind,
    pub cwd: String,
    pub role: SessionRole,
    pub runtime: Arc<Mutex<AgentRuntime>>,
    pub busy: AtomicBool,
    pub last_active: RwLock<Instant>,
    /// 当前在途调用的取消令牌（供 `cancel_summon` 与父会话级联取消使用）
    pub active_cancel: std::sync::Mutex<Option<CancellationToken>>,
    /// 若为 Codex 会话，缓存 `thread_id` 以便锁外/无 runtime 锁冲突检查
    pub codex_thread_id: Option<String>,
}

impl SessionSlot {
    pub fn touch(&self) {
        if let Ok(mut g) = self.last_active.write() {
            *g = Instant::now();
        }
    }

    pub fn last_active_instant(&self) -> Instant {
        self.last_active
            .read()
            .map(|g| *g)
            .unwrap_or_else(|_| Instant::now())
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::SeqCst);
        self.touch();
    }

    pub fn cancel_active(&self) {
        if let Ok(guard) = self.active_cancel.lock() {
            if let Some(ref tok) = *guard {
                tok.cancel();
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeBudget {
    pub active_count: usize,
    pub max_count: usize,
    pub busy_count: usize,
    pub idle_worker_count: usize,
    pub worker_count: usize,
    pub room_member_count: usize,
}

struct PoolIndex {
    slots: HashMap<String, Arc<SessionSlot>>,
    tokens: HashMap<String, TokenBinding>,
    /// call_id -> (owner_session_id, is_subagent, CancellationToken)
    active_calls: HashMap<String, (String, bool, CancellationToken)>,
}

impl PoolIndex {
    fn new() -> Self {
        Self {
            slots: HashMap::new(),
            tokens: HashMap::new(),
            active_calls: HashMap::new(),
        }
    }
}

pub struct RuntimePool {
    index: RwLock<PoolIndex>,
    pub pi_warm: Mutex<PiWarmPool>,
    pub event_hub: Arc<AgentEventHub>,
    bridge_base_url: RwLock<Option<String>>,
}

impl RuntimePool {
    pub fn new(event_hub: Arc<AgentEventHub>) -> Self {
        Self {
            index: RwLock::new(PoolIndex::new()),
            pi_warm: Mutex::new(PiWarmPool::new()),
            event_hub,
            bridge_base_url: RwLock::new(None),
        }
    }

    pub fn set_bridge_base_url(&self, url: String) {
        if let Ok(mut g) = self.bridge_base_url.write() {
            *g = Some(url);
        }
    }

    pub fn bridge_base_url(&self) -> Option<String> {
        self.bridge_base_url.read().ok().and_then(|g| g.clone())
    }

    pub fn get_slot(&self, session_id: &str) -> Option<Arc<SessionSlot>> {
        let g = self.index.read().ok()?;
        let slot = g.slots.get(session_id).cloned()?;
        slot.touch();
        Some(slot)
    }

    pub fn touch(&self, session_id: &str) {
        if let Ok(g) = self.index.read() {
            if let Some(slot) = g.slots.get(session_id) {
                slot.touch();
            }
        }
    }

    pub fn register_token(&self, token: String, binding: TokenBinding) {
        if let Ok(mut g) = self.index.write() {
            g.tokens.insert(token, binding);
        }
    }

    pub fn remove_token(&self, token: &str) {
        if let Ok(mut g) = self.index.write() {
            g.tokens.remove(token);
        }
    }

    pub fn lookup_token(&self, token: &str) -> Option<TokenBinding> {
        self.index.read().ok()?.tokens.get(token).cloned()
    }

    /// `PiWarmPool` 复用预热槽或群聊/桥接策略变化时原子更新 Token 绑定。
    pub fn update_token_binding<F>(&self, token: &str, f: F)
    where
        F: FnOnce(&mut TokenBinding),
    {
        if let Ok(mut g) = self.index.write() {
            if let Some(binding) = g.tokens.get_mut(token) {
                f(binding);
            }
        }
    }

    /// 按 `session_id` 更新其绑定 Token 的访问模式与桥接开关（供群聊逐轮切只读与前端开关使用）。
    pub fn update_session_policy(
        &self,
        session_id: &str,
        access_mode: Option<AccessMode>,
        confine_to_cwd: Option<bool>,
        bridge_enabled: Option<bool>,
    ) {
        if let Ok(mut g) = self.index.write() {
            let token_opt = g
                .slots
                .get(session_id)
                .and_then(|s| s.instance_token.clone());
            if let Some(tok) = token_opt {
                if let Some(binding) = g.tokens.get_mut(&tok) {
                    if let Some(am) = access_mode {
                        binding.access_mode = am;
                    }
                    if let Some(c) = confine_to_cwd {
                        binding.confine_to_cwd = c;
                    }
                    if let Some(b) = bridge_enabled {
                        binding.bridge_enabled = b;
                    }
                }
            }
        }
    }

    /// 查找指定主会话可复用的空闲桥接 Worker 槽位（仅匹配临时召唤 Worker，不与持久子代理槽位串台）。
    pub fn find_reusable_worker(
        &self,
        owner_session_id: &str,
        target_kind: AgentKind,
        access_mode: AccessMode,
        cwd: &str,
    ) -> Option<Arc<SessionSlot>> {
        let g = self.index.read().ok()?;
        let norm_cwd = cwd.trim().replace('\\', "/").to_ascii_lowercase();
        g.slots
            .values()
            .find(|slot| {
                slot.agent_kind == target_kind
                    && !slot.is_busy()
                    && slot.cwd.trim().replace('\\', "/").to_ascii_lowercase() == norm_cwd
                    && matches!(
                        &slot.role,
                        SessionRole::BridgeWorker {
                            owner_session_id: owner,
                            access_mode: am,
                            subagent_id: None,
                            ..
                        } if owner == owner_session_id && *am == access_mode
                    )
            })
            .cloned()
    }

    /// 列出指定主会话当前可复用的临时桥接子会话。
    pub fn list_reusable_workers_for_owner(&self, owner_session_id: &str) -> Vec<(String, AgentKind, AccessMode)> {
        let Ok(g) = self.index.read() else {
            return Vec::new();
        };
        g.slots
            .values()
            .filter_map(|slot| match &slot.role {
                SessionRole::BridgeWorker {
                    owner_session_id: owner,
                    access_mode,
                    subagent_id: None,
                    ..
                } if owner == owner_session_id => {
                    Some((slot.session_id.clone(), slot.agent_kind, *access_mode))
                }
                _ => None,
            })
            .collect()
    }

    /// 插入新槽位并在超过全局硬上限 `MAX_TOTAL_RUNTIMES` 时计算淘汰名单（在锁外停止进程！）。
    /// 淘汰优先级：空闲 BridgeWorker → 空闲 RoomMember → 空闲 UserPrimary；绝不淘汰 `busy` 或 `protected_sid`。
    pub fn insert_slot_and_plan_eviction(
        &self,
        slot: Arc<SessionSlot>,
    ) -> Vec<Arc<SessionSlot>> {
        let protected_sid = slot.session_id.clone();
        let mut victims = Vec::new();
        if let Ok(mut g) = self.index.write() {
            if let Some(old) = g.slots.insert(slot.session_id.clone(), slot) {
                if let Some(ref tok) = old.instance_token {
                    g.tokens.remove(tok);
                }
                victims.push(old);
            }

            while g.slots.len() > MAX_TOTAL_RUNTIMES {
                let candidate = pick_eviction_victim(&g.slots, &protected_sid);
                let Some(vid) = candidate else { break };
                if let Some(removed) = g.slots.remove(&vid) {
                    if let Some(ref tok) = removed.instance_token {
                        g.tokens.remove(tok);
                    }
                    victims.push(removed);
                }
            }
        }
        victims
    }

    /// 摘除单个槽位并清理其 Token，交由调用方在锁外停止进程。
    pub fn remove_slot(&self, session_id: &str) -> Option<Arc<SessionSlot>> {
        let mut g = self.index.write().ok()?;
        let removed = g.slots.remove(session_id)?;
        if let Some(ref tok) = removed.instance_token {
            g.tokens.remove(tok);
        }
        Some(removed)
    }

    /// 摘除池中与目标 Codex 单聊会话冲突的旧槽位；若冲突槽位属于活跃群聊成员则拒绝抢占。
    pub fn take_conflicting_codex(
        &self,
        target_session_id: &str,
        target_thread_id: Option<&str>,
    ) -> Result<Vec<Arc<SessionSlot>>, String> {
        let needle_tid = target_thread_id.map(str::trim).filter(|s| !s.is_empty());
        let mut g = self
            .index
            .write()
            .map_err(|_| "RuntimePool 锁异常".to_string())?;

        let mut hit_keys = Vec::new();
        for (sid, slot) in &g.slots {
            let same_session = sid == target_session_id;
            let same_thread = match (needle_tid, slot.codex_thread_id.as_deref()) {
                (Some(want), Some(have)) => have.eq_ignore_ascii_case(want),
                _ => false,
            };
            if same_session || same_thread {
                if let SessionRole::RoomMember { ref room_id, .. } = slot.role {
                    return Err(format!(
                        "该 Codex 线程正由群聊房间 ({room_id}) 使用，无法以单聊方式接管，请前往对应群聊查看"
                    ));
                }
                hit_keys.push(sid.clone());
            }
        }

        let mut removed = Vec::with_capacity(hit_keys.len());
        for key in hit_keys {
            if let Some(slot) = g.slots.remove(&key) {
                if let Some(ref tok) = slot.instance_token {
                    g.tokens.remove(tok);
                }
                removed.push(slot);
            }
        }
        Ok(removed)
    }

    pub fn register_active_call(
        &self,
        call_id: String,
        owner_session_id: String,
        cancel_token: CancellationToken,
    ) {
        self.register_active_call_with_kind(call_id, owner_session_id, false, cancel_token);
    }

    pub fn register_active_call_with_kind(
        &self,
        call_id: String,
        owner_session_id: String,
        is_subagent: bool,
        cancel_token: CancellationToken,
    ) {
        if let Ok(mut g) = self.index.write() {
            g.active_calls
                .insert(call_id, (owner_session_id, is_subagent, cancel_token));
        }
    }

    pub fn unregister_active_call(&self, call_id: &str) {
        if let Ok(mut g) = self.index.write() {
            g.active_calls.remove(call_id);
        }
    }

    pub fn cancel_call(&self, call_id: &str) -> bool {
        if let Ok(g) = self.index.read() {
            if let Some((_, _, tok)) = g.active_calls.get(call_id) {
                tok.cancel();
                return true;
            }
        }
        false
    }

    /// 仅取消由指定父会话发起的非持久子代理在途调用（供 `abort_session` 使用，不误杀后台长程子代理）。
    pub fn cancel_ephemeral_children_of(&self, owner_session_id: &str) -> usize {
        let mut count = 0;
        if let Ok(g) = self.index.read() {
            for (owner, is_subagent, tok) in g.active_calls.values() {
                if owner == owner_session_id && !is_subagent {
                    tok.cancel();
                    count += 1;
                }
            }
            for slot in g.slots.values() {
                if let SessionRole::BridgeWorker {
                    owner_session_id: owner,
                    subagent_id: None,
                    ..
                } = &slot.role
                {
                    if owner == owner_session_id {
                        slot.cancel_active();
                    }
                }
            }
        }
        count
    }

    /// 父会话关闭时，自动级联取消由其派生的全部在途调用（含显式召唤与子代理）。
    pub fn cancel_children_of(&self, owner_session_id: &str) -> usize {
        let mut count = 0;
        if let Ok(g) = self.index.read() {
            for (owner, _, tok) in g.active_calls.values() {
                if owner == owner_session_id {
                    tok.cancel();
                    count += 1;
                }
            }
            for slot in g.slots.values() {
                if let SessionRole::BridgeWorker {
                    owner_session_id: owner,
                    ..
                } = &slot.role
                {
                    if owner == owner_session_id {
                        slot.cancel_active();
                    }
                }
            }
        }
        count
    }

    /// 回收超过 `max_idle` 的空闲 BridgeWorker（传入 `Duration::ZERO` 可一键回收全部空闲 Worker；
    /// 定期回收时对持久异步子代理应用更宽裕的 `SUBAGENT_IDLE_TTL`）。
    pub fn take_idle_workers(&self, max_idle: Duration) -> Vec<Arc<SessionSlot>> {
        let now = Instant::now();
        let mut removed = Vec::new();
        if let Ok(mut g) = self.index.write() {
            let keys: Vec<String> = g
                .slots
                .iter()
                .filter_map(|(sid, slot)| match &slot.role {
                    SessionRole::BridgeWorker { subagent_id, .. } if !slot.is_busy() => {
                        let effective_ttl = if max_idle.is_zero() {
                            Duration::ZERO
                        } else if subagent_id.is_some() {
                            max_idle.max(SUBAGENT_IDLE_TTL)
                        } else {
                            max_idle
                        };
                        if now.saturating_duration_since(slot.last_active_instant()) >= effective_ttl {
                            Some(sid.clone())
                        } else {
                            None
                        }
                    }
                    _ => None,
                })
                .collect();
            for k in keys {
                if let Some(slot) = g.slots.remove(&k) {
                    if let Some(ref tok) = slot.instance_token {
                        g.tokens.remove(tok);
                    }
                    removed.push(slot);
                }
            }
        }
        removed
    }

    /// 摘除所有由指定父会话拥有的空闲 Worker（父会话关闭时清理）。
    pub fn take_workers_of_owner(&self, owner_session_id: &str) -> Vec<Arc<SessionSlot>> {
        let mut removed = Vec::new();
        if let Ok(mut g) = self.index.write() {
            let keys: Vec<String> = g
                .slots
                .iter()
                .filter_map(|(sid, slot)| match &slot.role {
                    SessionRole::BridgeWorker {
                        owner_session_id: owner,
                        ..
                    } if owner == owner_session_id => Some(sid.clone()),
                    _ => None,
                })
                .collect();
            for k in keys {
                if let Some(slot) = g.slots.remove(&k) {
                    if let Some(ref tok) = slot.instance_token {
                        g.tokens.remove(tok);
                    }
                    removed.push(slot);
                }
            }
        }
        removed
    }

    pub fn budget_snapshot(&self) -> RuntimeBudget {
        let Ok(g) = self.index.read() else {
            return RuntimeBudget {
                active_count: 0,
                max_count: MAX_TOTAL_RUNTIMES,
                busy_count: 0,
                idle_worker_count: 0,
                worker_count: 0,
                room_member_count: 0,
            };
        };
        let mut busy_count = 0;
        let mut idle_worker_count = 0;
        let mut worker_count = 0;
        let mut room_member_count = 0;
        for slot in g.slots.values() {
            let busy = slot.is_busy();
            if busy {
                busy_count += 1;
            }
            match slot.role {
                SessionRole::BridgeWorker { .. } => {
                    worker_count += 1;
                    if !busy {
                        idle_worker_count += 1;
                    }
                }
                SessionRole::RoomMember { .. } => {
                    room_member_count += 1;
                }
                SessionRole::UserPrimary => {}
            }
        }
        RuntimeBudget {
            active_count: g.slots.len(),
            max_count: MAX_TOTAL_RUNTIMES,
            busy_count,
            idle_worker_count,
            worker_count,
            room_member_count,
        }
    }

    pub async fn stop_all(&self) {
        let slots: Vec<Arc<SessionSlot>> = {
            if let Ok(mut g) = self.index.write() {
                for (_, _, tok) in g.active_calls.values() {
                    tok.cancel();
                }
                g.active_calls.clear();
                g.tokens.clear();
                g.slots.drain().map(|(_, s)| s).collect()
            } else {
                Vec::new()
            }
        };
        for slot in slots {
            slot.cancel_active();
            let mut rt = slot.runtime.lock().await;
            let _ = rt.stop().await;
        }
        let mut warm = self.pi_warm.lock().await;
        warm.stop().await;
    }
}

/// 在锁外停止被淘汰槽位并对普通单聊补发 `session_evicted`。
pub async fn stop_evicted_slots(app: &AppHandle, victims: Vec<Arc<SessionSlot>>) {
    for slot in victims {
        slot.cancel_active();
        {
            let mut rt = slot.runtime.lock().await;
            let _ = rt.stop().await;
        }
        if matches!(slot.role, SessionRole::UserPrimary) {
            let _ = app.emit(
                "session_evicted",
                serde_json::json!({ "sessionId": slot.session_id }),
            );
        }
    }
}

fn eviction_priority(role: &SessionRole) -> u8 {
    match role {
        SessionRole::BridgeWorker {
            subagent_id: None, ..
        } => 0,
        SessionRole::BridgeWorker {
            subagent_id: Some(_),
            ..
        } => 1,
        SessionRole::RoomMember { .. } => 2,
        SessionRole::UserPrimary => 3,
    }
}

fn pick_eviction_victim(
    slots: &HashMap<String, Arc<SessionSlot>>,
    protected_sid: &str,
) -> Option<String> {
    slots
        .iter()
        .filter(|(sid, slot)| sid.as_str() != protected_sid && !slot.is_busy())
        .min_by_key(|(_, slot)| (eviction_priority(&slot.role), slot.last_active_instant()))
        .map(|(sid, _)| sid.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_are_unique_and_64_hex_chars() {
        let a = generate_instance_token();
        let b = generate_instance_token();
        assert_eq!(a.len(), 64);
        assert_eq!(b.len(), 64);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
