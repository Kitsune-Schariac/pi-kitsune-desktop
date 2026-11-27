//! Layer 0 共享运行时底座:
//! - `event_hub`: 双路事件总线与 `EventSink`（编译期收口所有后端事件发射）
//! - `registry`: Kitsune 编排会话登记表（隔离侧栏历史并防止 Codex 写锁冲突误杀）
//! - `pool`: 两级细粒度锁进程池、全局进程预算上限、每实例 Token 绑定与空闲回收
//! - `invoker`: 跨后端统一调用器（一 Worker 一轮、取消限时等终态与强杀重建、级联中止）
//! - `write_lease`: 跨入口统一工作区写租约仲裁与委派审批中枢

pub mod event_hub;
pub mod invoker;
pub mod pool;
pub mod registry;
pub mod write_lease;
