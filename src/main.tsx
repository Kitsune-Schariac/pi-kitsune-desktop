import React from "react";
import ReactDOM from "react-dom/client";
import { listen } from "@tauri-apps/api/event";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { useSessionStore } from "./store/session";
import { useBridgeStore } from "./store/bridge";
import { useRoomsStore } from "./store/rooms";
import { applyAccent, useThemeStore } from "./store/theme";
import type { AgentEventPayload } from "./lib/agent";
import type {
  BridgeEvent,
  DelegatedInteractionEvent,
  SubagentEventPayload,
  WakeupStateSnapshot,
  WriteLeaseSnapshot,
} from "./lib/bridge";
import type { RoomEvent } from "./lib/room";
// 拉丁字形用内置 Inter (可变字重, 接近 SF Pro), 按 unicode-range 分片只加载用到的那片;
// 中文不打包, 走系统黑体 (苹方 / 微软雅黑 UI), 见 index.css --f-ui
import "@fontsource-variable/inter";
import "./index.css";

// 首帧就写好明暗与强调色 (store 构造时已读出持久化偏好), 避免先闪一帧白底 / 墨色
document.documentElement.dataset.base = useThemeStore.getState().resolved;
applyAccent(useThemeStore.getState().accent);

// 全局注册统一 Agent 事件监听: 放在 React 组件树外, 只执行一次
// (不放进 useEffect 是因为 React.StrictMode 会双跑, async listen 易泄漏导致流式文字重复)
listen<AgentEventPayload>("agent_event", (e) => {
  useSessionStore.getState().handleEvent(e.payload);
});

// Rust 侧 LRU 淘汰子进程时 emit: 标记 detached (entries 保留), 切回走 reattach 秒切
listen<{ sessionId: string }>("session_evicted", (e) => {
  useSessionStore.getState().markDetached(e.payload.sessionId);
});

// 跨 Agent 召唤 / 桥接事件 (顶层单次注册，防 StrictMode 重复订阅)
listen<BridgeEvent>("bridge_event", (e) => {
  useBridgeStore.getState().handleEvent(e.payload);
});

// 异步子代理线程状态事件 & 父会话自动唤醒状态事件 (顶层单次注册)
listen<SubagentEventPayload>("subagent_event", (e) => {
  useBridgeStore.getState().handleSubagentEvent(e.payload);
});

listen<WakeupStateSnapshot>("wakeup_state_changed", (e) => {
  useBridgeStore.getState().handleWakeupStateChanged(e.payload);
});

// 多 Agent 群聊元事件 (顶层单次注册；流式正文复用 agent_event 隐藏会话)
listen<RoomEvent>("room_event", (e) => {
  useRoomsStore.getState().handleEvent(e.payload);
});

// 委派审批/提问与全局工作区写租约变更 (顶层单次注册)
listen<DelegatedInteractionEvent>("delegated_interaction", (e) => {
  useBridgeStore.getState().handleDelegatedInteraction(e.payload);
});

listen<{ leases: WriteLeaseSnapshot[] }>("write_lease_changed", (e) => {
  useBridgeStore.getState().handleWriteLeasesChanged(e.payload?.leases ?? []);
});

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <ErrorBoundary>
      <App />
    </ErrorBoundary>
  </React.StrictMode>,
);
