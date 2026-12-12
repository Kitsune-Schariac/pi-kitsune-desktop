// 纯 UI 状态 store (design §3.2): 外壳的展开 / 页签 / 选中步, 与数据 store 分离。
// 持久化: paneOpen / listMode / dockPinned 落 localStorage; inspectorOpen (右上角收纳卡片展开)
// 不持久化, 启动初值跟随钉住偏好: 钉住过的用户启动即以固定一栏展开, 没钉过的默认收起。
// selectedStepId 随会话切换清空。
import { create } from "zustand";
import type { AgentKind } from "../lib/agent";

const PANE_OPEN_KEY = "kitsune.paneOpen";
const LEGACY_SIDEBAR_COLLAPSED_KEY = "kitsune.sidebarCollapsed";
const LIST_MODE_KEY = "kitsune.listMode";
const DOCK_PINNED_KEY = "kitsune.dockPinned";

export type InspectorTab = "overview" | "files" | "git" | "agents";
export type SessionListMode = "recent" | "projects";
export type AgentFilter = "all" | "rooms" | AgentKind;

/** 首次读取 paneOpen: 无新键时从旧 kitsune.sidebarCollapsed 迁移 (旧键 1 = 收起), 迁完删旧键 */
function readPaneOpen(): boolean {
  const saved = localStorage.getItem(PANE_OPEN_KEY);
  if (saved !== null) return saved === "1";
  const legacy = localStorage.getItem(LEGACY_SIDEBAR_COLLAPSED_KEY);
  if (legacy !== null) {
    const open = legacy !== "1";
    localStorage.setItem(PANE_OPEN_KEY, open ? "1" : "0");
    localStorage.removeItem(LEGACY_SIDEBAR_COLLAPSED_KEY);
    return open;
  }
  return true;
}

function readDockPinned(): boolean {
  try {
    return localStorage.getItem(DOCK_PINNED_KEY) === "1";
  } catch {
    return false;
  }
}

function readListMode(): SessionListMode {
  // 默认「最近」(design §6): 新用户先看到跨项目时间线; 存过「项目」的用户保持原选择
  return localStorage.getItem(LIST_MODE_KEY) === "projects" ? "projects" : "recent";
}

interface UiStore {
  /** 会话列表展开 (持久化 kitsune.paneOpen) */
  paneOpen: boolean;
  /** 会话列表视图: 最近 / 项目 (持久化 kitsune.listMode) */
  listMode: SessionListMode;
  /** 侧栏 Agent 过滤胶囊 (不持久化, 启动默认全部) */
  agentFilter: AgentFilter;
  /** 收纳卡片展开 (不持久化, 启动初值 = dockPinned) */
  inspectorOpen: boolean;
  /** 收纳卡片钉住成固定一栏 (持久化 kitsune.dockPinned) */
  dockPinned: boolean;
  /** 本次展开要不要把焦点移进卡片: 只有点入口置真, 卡片消费后复位; 点步骤、代理事件这类程序触发的展开不抢焦点 */
  focusDockOnOpen: boolean;
  inspectorTab: InspectorTab;
  /** 检查器选中的步骤条目 id (ChatEntry.id); 切会话时清空 */
  selectedStepId: string | null;
  /** 「在时间线定位」递增信号: Timeline 订阅后 scrollIntoView + 闪烁 */
  locateStepSeq: number;
  togglePane: () => void;
  setListMode: (mode: SessionListMode) => void;
  setAgentFilter: (filter: AgentFilter) => void;
  setInspectorOpen: (open: boolean, opts?: { focus?: boolean }) => void;
  toggleDockPinned: () => void;
  consumeDockFocus: () => void;
  setInspectorTab: (tab: InspectorTab) => void;
  /** 选中步骤 + 切详情页签 + 打开检查器 */
  openStep: (id: string) => void;
  clearStep: () => void;
  /** 请求时间线定位当前选中步骤 (递增信号) */
  locateStep: () => void;
  /** 程序内文件查看器: 会话里点开的文本文件 (path 已解析为绝对路径, line 为跳转行) */
  viewer: { path: string; line: number | null } | null;
  openViewer: (path: string, line: number | null) => void;
  closeViewer: () => void;
}

const initialDockPinned = readDockPinned();

export const useUiStore = create<UiStore>((set) => ({
  paneOpen: window.innerWidth >= 700 && readPaneOpen(),
  listMode: readListMode(),
  agentFilter: "all",
  inspectorOpen: initialDockPinned,
  dockPinned: initialDockPinned,
  focusDockOnOpen: false,
  inspectorTab: "overview",
  selectedStepId: null,
  locateStepSeq: 0,
  viewer: null,

  togglePane: () =>
    set((s) => {
      const next = !s.paneOpen;
      try {
        localStorage.setItem(PANE_OPEN_KEY, next ? "1" : "0");
      } catch {
        /* ignore */
      }
      return { paneOpen: next };
    }),

  setListMode: (mode) => {
    set({ listMode: mode });
    try {
      localStorage.setItem(LIST_MODE_KEY, mode);
    } catch {
      /* ignore */
    }
  },

  setAgentFilter: (agentFilter) => set({ agentFilter }),

  setInspectorOpen: (open, opts) =>
    set({ inspectorOpen: open, focusDockOnOpen: Boolean(open && opts?.focus) }),
  toggleDockPinned: () =>
    set((s) => {
      const next = !s.dockPinned;
      try {
        localStorage.setItem(DOCK_PINNED_KEY, next ? "1" : "0");
      } catch {
        /* ignore */
      }
      return { dockPinned: next };
    }),
  consumeDockFocus: () => set({ focusDockOnOpen: false }),
  setInspectorTab: (tab) => set({ inspectorTab: tab }),

  openStep: (id) =>
    set({ selectedStepId: id, inspectorTab: "overview", inspectorOpen: true, focusDockOnOpen: false }),

  clearStep: () => set({ selectedStepId: null }),

  locateStep: () => set((s) => ({ locateStepSeq: s.locateStepSeq + 1 })),

  openViewer: (path, line) => set({ viewer: { path, line } }),
  closeViewer: () => set({ viewer: null }),
}));
