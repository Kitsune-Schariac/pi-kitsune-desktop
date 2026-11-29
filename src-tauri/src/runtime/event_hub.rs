//! 双路事件总线 (`AgentEventHub`) 与后端统一发射句柄 (`EventSink`):
//! - 前端推送保持 100% 既有 `"agent_event"` 契约零回归；
//! - Rust 内部订阅采用双轨设计: 关键控制事件走可靠通道（绝不丢 `TurnSettled`/`PermissionRequest`），
//!   高频文本/思考增量走有界累加器（避免慢消费者 OOM）。

use crate::backends::UnifiedEvent;
use serde_json::json;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tauri::{AppHandle, Emitter};
use tokio::sync::{mpsc, watch};

/// 内部订阅者有界文本缓冲上限（字节）：足够覆盖 16KB 裁剪与检查器摘要，杜绝 OOM。
const MAX_ACC_BYTES: usize = 256 * 1024;

#[derive(Debug, Default)]
pub struct TextAccumulator {
    text: String,
    truncated_bytes: usize,
}

impl TextAccumulator {
    pub fn push_str(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if self.text.len() + delta.len() <= MAX_ACC_BYTES {
            self.text.push_str(delta);
        } else {
            let remain = MAX_ACC_BYTES.saturating_sub(self.text.len());
            if remain > 0 {
                // 按合法 UTF-8 字符边界截取剩余空间
                let mut end = remain;
                while end > 0 && !delta.is_char_boundary(end) {
                    end -= 1;
                }
                self.text.push_str(&delta[..end]);
                self.truncated_bytes += delta.len() - end;
            } else {
                self.truncated_bytes += delta.len();
            }
        }
    }

    pub fn snapshot(&self) -> (String, usize) {
        (self.text.clone(), self.truncated_bytes)
    }
}

struct SubscriberSlot {
    id: u64,
    critical_tx: mpsc::UnboundedSender<UnifiedEvent>,
    activity_tx: watch::Sender<u64>,
    text_acc: Arc<Mutex<TextAccumulator>>,
}

/// 判断事件是否属于活跃推进事件（用于无活动超时时钟 `InactivityClock::kick`）。
fn is_activity_event(ev: &UnifiedEvent) -> bool {
    matches!(
        ev,
        UnifiedEvent::TextDelta { .. }
            | UnifiedEvent::ThinkingDelta { .. }
            | UnifiedEvent::ToolCallDelta { .. }
            | UnifiedEvent::ToolStart { .. }
            | UnifiedEvent::ToolUpdate { .. }
            | UnifiedEvent::ToolEnd { .. }
            | UnifiedEvent::AssistantEnd { .. }
    )
}

/// 判断事件是否属于关键控制帧（必须可靠无损送达内部调用器）。
fn is_critical_event(ev: &UnifiedEvent) -> bool {
    matches!(
        ev,
        UnifiedEvent::TurnStart
            | UnifiedEvent::AssistantEnd { .. }
            | UnifiedEvent::ToolStart { .. }
            | UnifiedEvent::ToolEnd { .. }
            | UnifiedEvent::PermissionRequest { .. }
            | UnifiedEvent::UserPrompt { .. }
            | UnifiedEvent::SessionMeta { .. }
            | UnifiedEvent::TurnSettled
            | UnifiedEvent::ProcessExit { .. }
    )
}

pub struct AgentEventHub {
    app: Option<AppHandle>,
    subscribers: RwLock<HashMap<String, Vec<SubscriberSlot>>>,
    next_sub_id: AtomicU64,
}

impl AgentEventHub {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app: Some(app),
            subscribers: RwLock::new(HashMap::new()),
            next_sub_id: AtomicU64::new(1),
        }
    }

    pub fn new_headless() -> Self {
        Self {
            app: None,
            subscribers: RwLock::new(HashMap::new()),
            next_sub_id: AtomicU64::new(1),
        }
    }

    pub fn sink(self: &Arc<Self>, session_id: String) -> EventSink {
        EventSink {
            session_id: Arc::new(RwLock::new(session_id)),
            hub: Arc::clone(self),
        }
    }

    pub fn publish(&self, session_id: &str, event: UnifiedEvent) {
        if matches!(
            event,
            UnifiedEvent::TurnStart | UnifiedEvent::AssistantStart { .. }
        ) {
            if matches!(event, UnifiedEvent::TurnStart) {
                crate::bridge::tools::global_turn_budget().on_turn_start(session_id);
            }
            crate::runtime::wakeup::global_wakeup_coordinator().on_session_turn_active(session_id);
        }
        if matches!(
            event,
            UnifiedEvent::TurnSettled | UnifiedEvent::ProcessExit { .. }
        ) {
            crate::runtime::write_lease::global_write_leases().release_for_session(session_id);
            crate::runtime::wakeup::global_wakeup_coordinator().on_session_turn_settled(session_id);
        }
        if let Some(ref app) = self.app {
            let _ = app.emit(
                "agent_event",
                json!({
                    "sessionId": session_id,
                    "event": &event,
                }),
            );
        }

        // 先尝试读锁快速分发；仅当发现已 drop 的死订阅者时再升级写锁清理
        let mut has_dead = false;
        if let Ok(guard) = self.subscribers.read() {
            if let Some(list) = guard.get(session_id) {
                let critical = is_critical_event(&event);
                let active = is_activity_event(&event);
                for slot in list {
                    if let UnifiedEvent::TextDelta { ref delta } = event {
                        if let Ok(mut acc) = slot.text_acc.lock() {
                            acc.push_str(delta);
                        }
                    }
                    if active {
                        slot.activity_tx.send_modify(|n| *n = n.wrapping_add(1));
                    }
                    if critical && slot.critical_tx.send(event.clone()).is_err() {
                        has_dead = true;
                    }
                }
            }
        }

        if has_dead {
            if let Ok(mut guard) = self.subscribers.write() {
                if let Some(list) = guard.get_mut(session_id) {
                    list.retain(|s| !s.critical_tx.is_closed());
                    if list.is_empty() {
                        guard.remove(session_id);
                    }
                }
            }
        }
    }

    pub fn subscribe(self: &Arc<Self>, session_id: impl Into<String>) -> EventSubscription {
        let session_id = session_id.into();
        let sub_id = self.next_sub_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();
        let (activity_tx, activity_rx) = watch::channel(0u64);
        let text_acc = Arc::new(Mutex::new(TextAccumulator::default()));

        if let Ok(mut guard) = self.subscribers.write() {
            guard
                .entry(session_id.clone())
                .or_default()
                .push(SubscriberSlot {
                    id: sub_id,
                    critical_tx: tx,
                    activity_tx,
                    text_acc: Arc::clone(&text_acc),
                });
        }

        EventSubscription {
            hub: Arc::clone(self),
            session_id,
            sub_id,
            critical_rx: rx,
            activity_rx,
            text_acc,
        }
    }

    fn unsubscribe(&self, session_id: &str, sub_id: u64) {
        if let Ok(mut guard) = self.subscribers.write() {
            if let Some(list) = guard.get_mut(session_id) {
                list.retain(|s| s.id != sub_id);
                if list.is_empty() {
                    guard.remove(session_id);
                }
            }
        }
    }
}

/// 后端事件统一发射句柄（替代散落各处的 `app.emit("agent_event", ...)`）。
#[derive(Clone)]
pub struct EventSink {
    session_id: Arc<RwLock<String>>,
    hub: Arc<AgentEventHub>,
}

impl EventSink {
    pub fn emit(&self, event: UnifiedEvent) {
        let sid = self
            .session_id
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.hub.publish(&sid, event);
    }

    pub fn session_id(&self) -> String {
        self.session_id
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    /// `PiWarmPool` 复用预热进程时原地换绑目标 `session_id`，零重连开销。
    pub fn rebind_session(&self, new_session_id: String) {
        if let Ok(mut guard) = self.session_id.write() {
            *guard = new_session_id;
        }
    }
}

/// RAII 订阅守卫：Drop 时自动从 `AgentEventHub` 反注册，防止内存泄漏。
pub struct EventSubscription {
    hub: Arc<AgentEventHub>,
    session_id: String,
    sub_id: u64,
    pub critical_rx: mpsc::UnboundedReceiver<UnifiedEvent>,
    pub activity_rx: watch::Receiver<u64>,
    text_acc: Arc<Mutex<TextAccumulator>>,
}

impl EventSubscription {
    pub fn snapshot_text(&self) -> (String, usize) {
        self.text_acc
            .lock()
            .map(|g| g.snapshot())
            .unwrap_or_default()
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        self.hub.unsubscribe(&self.session_id, self.sub_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sink_rebind_routes_critical_and_text_events() {
        let hub = Arc::new(AgentEventHub::new_headless());
        let sink = hub.sink("warm_1".into());
        let mut sub_real = hub.subscribe("sess_real");

        // 换绑前事件不进 sess_real
        sink.emit(UnifiedEvent::TextDelta {
            delta: "ignored".into(),
        });
        sink.rebind_session("sess_real".into());
        sink.emit(UnifiedEvent::TurnStart);
        sink.emit(UnifiedEvent::TextDelta {
            delta: "hello ".into(),
        });
        sink.emit(UnifiedEvent::TextDelta {
            delta: "world".into(),
        });
        sink.emit(UnifiedEvent::TurnSettled);

        assert_eq!(sub_real.critical_rx.recv().await, Some(UnifiedEvent::TurnStart));
        assert_eq!(
            sub_real.critical_rx.recv().await,
            Some(UnifiedEvent::TurnSettled)
        );
        let (text, trunc) = sub_real.snapshot_text();
        assert_eq!(text, "hello world");
        assert_eq!(trunc, 0);
    }

    #[test]
    fn drop_subscription_cleans_up_hub_entry() {
        let hub = Arc::new(AgentEventHub::new_headless());
        {
            let _sub = hub.subscribe("s_drop");
            assert!(hub.subscribers.read().unwrap().contains_key("s_drop"));
        }
        assert!(!hub.subscribers.read().unwrap().contains_key("s_drop"));
    }

    #[tokio::test]
    async fn activity_rx_advances_on_streaming_deltas_and_tool_updates() {
        let hub = Arc::new(AgentEventHub::new_headless());
        let mut sub = hub.subscribe("s_act");
        assert_eq!(*sub.activity_rx.borrow_and_update(), 0);

        hub.publish(
            "s_act",
            UnifiedEvent::ThinkingDelta {
                delta: "思考中".into(),
            },
        );
        sub.activity_rx.changed().await.unwrap();
        assert_eq!(*sub.activity_rx.borrow_and_update(), 1);

        hub.publish(
            "s_act",
            UnifiedEvent::ToolUpdate {
                tool_call_id: "t1".into(),
                partial_result: serde_json::json!({ "ok": true }),
            },
        );
        sub.activity_rx.changed().await.unwrap();
        assert_eq!(*sub.activity_rx.borrow_and_update(), 2);
    }
}
