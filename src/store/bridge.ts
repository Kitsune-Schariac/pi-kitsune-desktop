// 跨 Agent 召唤 / 桥接、持久化子代理线程、自动唤醒状态与进程预算 store
import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type {
  AgentKind,
  PermissionRequest,
  UserPromptRequest,
  UserPromptResponse,
} from "../lib/agent";
import type {
  BridgeCallRecord,
  BridgeConfig,
  BridgeEvent,
  BridgeHistoryRecord,
  DelegatedInteractionEvent,
  RuntimeBudget,
  SubagentDetail,
  SubagentEventPayload,
  SubagentRecord,
  WakeupStateSnapshot,
  WorktreeCleanupResult,
  WorktreeDiffReport,
  WorktreeMergeResult,
  WriteLeaseSnapshot,
} from "../lib/bridge";
import { useSessionStore } from "./session";
import { useUiStore } from "./ui";

export const EMPTY_SUBAGENT_IDS: string[] = [];

interface BridgeStore {
  callsById: Record<string, BridgeCallRecord>;
  /** 每个主会话对应的调用 ID 顺序列表 */
  orderByOwner: Record<string, string[]>;
  /** `toolCallId -> callId[]` 索引（支持并行多目标扇出绑定到同一主会话工具步） */
  callIdsByToolCallId: Record<string, string[]>;
  /** 会话级桥接开关镜像 */
  sessionBridgeEnabled: Record<string, boolean>;
  /** 全局桥接配置 (`~/.pi-kitsune/bridge-config.json`) */
  config: BridgeConfig | null;
  configLoading: boolean;
  /** 检查器「代理」页签当前下钻查看的调用 ID */
  selectedWorkerCallId: string | null;
  /** 检查器「代理」页签当前下钻查看的持久化子代理 ID */
  selectedSubagentId: string | null;
  /** 全局运行中进程预算 */
  budget: RuntimeBudget | null;
  reclaiming: boolean;
  /** 卡片/气泡就地内嵌展示的待决委派权限审批 */
  delegatedPermissions: PermissionRequest[];
  /** 卡片/气泡就地内嵌展示的待决委派引导提问 */
  delegatedPrompts: UserPromptRequest[];
  /** 全局工作区写租约实时快照（跨单聊 / 桥接可写 / 群聊单点可写） */
  writeLeases: WriteLeaseSnapshot[];
  /** 持久化异步子代理线程索引 (`subagentId -> SubagentRecord`) */
  subagentsById: Record<string, SubagentRecord>;
  /** 按父会话分组的子代理 ID 列表 */
  subagentIdsByOwner: Record<string, string[]>;
  /** 每个父会话的自动唤醒状态快照 */
  wakeupByOwner: Record<string, WakeupStateSnapshot>;

  handleEvent: (ev: BridgeEvent) => void;
  handleSubagentEvent: (ev: SubagentEventPayload) => void;
  handleWakeupStateChanged: (snap: WakeupStateSnapshot) => void;
  handleDelegatedInteraction: (ev: DelegatedInteractionEvent) => void;
  handleWriteLeasesChanged: (leases: WriteLeaseSnapshot[]) => void;
  refreshWriteLeases: () => Promise<void>;
  respondDelegatedPermission: (
    req: PermissionRequest,
    allow: boolean,
    opts?: { reason?: string; optionId?: string },
  ) => Promise<void>;
  respondDelegatedPrompt: (
    req: UserPromptRequest,
    response: UserPromptResponse,
  ) => Promise<void>;
  summonAgent: (
    ownerSessionId: string,
    targetKind: AgentKind,
    prompt: string,
    opts?: { model?: string; timeoutSec?: number },
  ) => Promise<string>;
  cancelCall: (callId: string) => Promise<void>;
  markAdopted: (callId: string) => void;
  dismissCall: (callId: string) => void;
  openWorkerInspector: (callId: string) => void;
  clearWorkerInspector: () => void;
  openSubagentInspector: (subagentId: string) => void;
  clearSubagentInspector: () => void;
  refreshBudget: () => Promise<void>;
  reclaimIdleWorkers: () => Promise<number>;
  loadConfig: () => Promise<BridgeConfig | null>;
  saveConfig: (config: BridgeConfig) => Promise<BridgeConfig>;
  recordSessionBridgeState: (sessionId: string, enabled: boolean) => void;
  setSessionBridgeEnabled: (
    sessionId: string,
    enabled: boolean,
  ) => Promise<{ enabled: boolean; effectiveTiming: "next_turn" | "new_session" }>;
  loadHistoryForSession: (ownerSessionId: string) => Promise<void>;
  loadSubagentsForSession: (ownerSessionId: string) => Promise<void>;
  loadAllSubagents: () => Promise<void>;
  readSubagentDetail: (subagentId: string, tailEvents?: number) => Promise<SubagentDetail>;
  setParentAutoWake: (ownerSessionId: string, enabled: boolean) => Promise<WakeupStateSnapshot>;
  resumeParentAutoWake: (ownerSessionId: string) => Promise<WakeupStateSnapshot>;
  stopSubagent: (subagentId: string) => Promise<void>;
  stopAllSubagents: (ownerSessionId: string) => Promise<number>;
  sendSubagentUserMessage: (
    subagentId: string,
    message: string,
    interrupt?: boolean,
  ) => Promise<void>;
  loadSubagentWorktreeDiff: (subagentId: string) => Promise<WorktreeDiffReport>;
  mergeSubagentWorktree: (
    subagentId: string,
    opts?: { commitMessage?: string; cleanupAfterMerge?: boolean },
  ) => Promise<WorktreeMergeResult>;
  cleanupSubagentWorktree: (subagentId: string, force?: boolean) => Promise<WorktreeCleanupResult>;
}

function mergeSubagentRecords(
  state: BridgeStore,
  records: SubagentRecord[],
): Pick<BridgeStore, "subagentsById" | "subagentIdsByOwner"> {
  const subagentsById = { ...state.subagentsById };
  const subagentIdsByOwner = { ...state.subagentIdsByOwner };
  for (const r of records) {
    subagentsById[r.subagentId] = r;
    const prev = subagentIdsByOwner[r.ownerSessionId] ?? [];
    if (!prev.includes(r.subagentId)) {
      subagentIdsByOwner[r.ownerSessionId] = [r.subagentId, ...prev];
    }
    if (r.workerSessionId) {
      useSessionStore.getState().ensureHiddenSession(r.workerSessionId, {
        agentKind: r.target,
        cwd: r.cwd,
        role: "bridge",
        label: r.role ?? undefined,
      });
    }
  }
  return { subagentsById, subagentIdsByOwner };
}

export const useBridgeStore = create<BridgeStore>((set, get) => ({
  callsById: {},
  orderByOwner: {},
  callIdsByToolCallId: {},
  sessionBridgeEnabled: {},
  config: null,
  configLoading: false,
  selectedWorkerCallId: null,
  selectedSubagentId: null,
  budget: null,
  reclaiming: false,
  delegatedPermissions: [],
  delegatedPrompts: [],
  writeLeases: [],
  subagentsById: {},
  subagentIdsByOwner: {},
  wakeupByOwner: {},

  handleSubagentEvent: (ev) => {
    const r = ev?.subagent;
    if (!r?.subagentId) return;
    set((state) => mergeSubagentRecords(state, [r]));
    void get().refreshBudget();
  },

  handleWakeupStateChanged: (snap) => {
    if (!snap?.ownerSessionId) return;
    set((state) => ({
      wakeupByOwner: {
        ...state.wakeupByOwner,
        [snap.ownerSessionId]: snap,
      },
    }));
  },

  handleDelegatedInteraction: (ev) => {
    if (ev.type === "permission_request") {
      set((state) => {
        if (state.delegatedPermissions.some((r) => r.id === ev.request.id)) return state;
        return { delegatedPermissions: [...state.delegatedPermissions, ev.request] };
      });
      return;
    }
    if (ev.type === "user_prompt") {
      set((state) => {
        if (state.delegatedPrompts.some((r) => r.id === ev.request.id)) return state;
        return { delegatedPrompts: [...state.delegatedPrompts, ev.request] };
      });
      return;
    }
    if (ev.type === "resolved") {
      set((state) => ({
        delegatedPermissions: state.delegatedPermissions.filter((r) => r.id !== ev.requestId),
        delegatedPrompts: state.delegatedPrompts.filter((r) => r.id !== ev.requestId),
      }));
    }
  },

  handleWriteLeasesChanged: (leases) => {
    set({ writeLeases: Array.isArray(leases) ? leases : [] });
  },

  refreshWriteLeases: async () => {
    try {
      const leases = await invoke<WriteLeaseSnapshot[]>("list_write_leases");
      set({ writeLeases: Array.isArray(leases) ? leases : [] });
    } catch {
      /* ignore */
    }
  },

  respondDelegatedPermission: async (req, allow, opts) => {
    const targetSessionId = req.origin?.targetSessionId;
    if (!targetSessionId) return;
    set((state) => ({
      delegatedPermissions: state.delegatedPermissions.filter((r) => r.id !== req.id),
    }));
    try {
      await invoke("respond_permission", {
        sessionId: targetSessionId,
        requestId: req.id,
        allow,
        reason: opts?.reason ?? null,
        optionId: opts?.optionId ?? null,
      });
    } catch (e) {
      useSessionStore.getState().notify(`提交委派审批失败: ${String(e)}`, "error");
    }
  },

  respondDelegatedPrompt: async (req, response) => {
    const targetSessionId = req.origin?.targetSessionId;
    if (!targetSessionId) return;
    set((state) => ({
      delegatedPrompts: state.delegatedPrompts.filter((r) => r.id !== req.id),
    }));
    try {
      await invoke("respond_user_prompt", {
        sessionId: targetSessionId,
        requestId: req.id,
        response,
      });
    } catch (e) {
      useSessionStore.getState().notify(`提交委派提问回复失败: ${String(e)}`, "error");
    }
  },

  handleEvent: (ev) => {
    if (ev.type === "call_started") {
      const owner = useSessionStore.getState().sessions[ev.ownerSessionId];
      if (ev.workerSessionId) {
        useSessionStore.getState().ensureHiddenSession(ev.workerSessionId, {
          agentKind: ev.targetKind,
          cwd: owner?.cwd ?? "",
          role: ev.kind,
        });
      }
      set((state) => {
        const rec: BridgeCallRecord = {
          callId: ev.callId,
          kind: ev.kind,
          ownerSessionId: ev.ownerSessionId,
          workerSessionId: ev.workerSessionId,
          callerKind: ev.callerKind,
          targetKind: ev.targetKind,
          mode: ev.mode,
          toolCallId: ev.toolCallId ?? null,
          promptPreview: ev.promptPreview,
          startedAt: ev.startedAt,
          finishedAt: null,
          status: "running",
          reply: "",
          truncated: false,
          toolSummary: [],
          usage: null,
          durationMs: null,
          error: null,
        };
        const prevOrder = state.orderByOwner[ev.ownerSessionId] ?? [];
        const nextOrder = prevOrder.includes(ev.callId) ? prevOrder : [...prevOrder, ev.callId];
        let nextToolMap = state.callIdsByToolCallId;
        if (ev.toolCallId) {
          const prevIds = state.callIdsByToolCallId[ev.toolCallId] ?? [];
          if (!prevIds.includes(ev.callId)) {
            nextToolMap = {
              ...state.callIdsByToolCallId,
              [ev.toolCallId]: [...prevIds, ev.callId],
            };
          }
        }
        return {
          callsById: { ...state.callsById, [ev.callId]: rec },
          orderByOwner: { ...state.orderByOwner, [ev.ownerSessionId]: nextOrder },
          callIdsByToolCallId: nextToolMap,
        };
      });
      void get().refreshBudget();
      return;
    }

    if (ev.type === "call_finished") {
      set((state) => {
        const prev = state.callsById[ev.callId];
        const owner = useSessionStore.getState().sessions[ev.ownerSessionId];
        const next: BridgeCallRecord = prev
          ? {
              ...prev,
              workerSessionId: ev.workerSessionId || prev.workerSessionId,
              status: ev.status,
              reply: ev.reply,
              truncated: ev.truncated,
              toolSummary: ev.toolSummary ?? [],
              usage: ev.usage ?? null,
              durationMs: ev.durationMs,
              finishedAt: Date.now(),
              error: ev.error ?? null,
            }
          : {
              callId: ev.callId,
              kind: ev.kind,
              ownerSessionId: ev.ownerSessionId,
              workerSessionId: ev.workerSessionId,
              callerKind: owner?.agentKind ?? "pi",
              targetKind: ev.targetKind,
              mode: "read_only",
              toolCallId: null,
              promptPreview: "",
              startedAt: Date.now(),
              finishedAt: Date.now(),
              status: ev.status,
              reply: ev.reply,
              truncated: ev.truncated,
              toolSummary: ev.toolSummary ?? [],
              usage: ev.usage ?? null,
              durationMs: ev.durationMs,
              error: ev.error ?? null,
            };
        const prevOrder = state.orderByOwner[ev.ownerSessionId] ?? [];
        const nextOrder = prevOrder.includes(ev.callId) ? prevOrder : [...prevOrder, ev.callId];
        return {
          callsById: { ...state.callsById, [ev.callId]: next },
          orderByOwner: { ...state.orderByOwner, [ev.ownerSessionId]: nextOrder },
        };
      });
      void get().refreshBudget();
    }
  },

  summonAgent: async (ownerSessionId, targetKind, prompt, opts) => {
    const res = await invoke<{ callId: string }>("summon_agent", {
      ownerSessionId,
      targetKind,
      prompt,
      model: opts?.model ?? null,
      timeoutSec: opts?.timeoutSec ?? null,
    });
    return res.callId;
  },

  cancelCall: async (callId) => {
    try {
      await invoke<boolean>("cancel_summon", { callId });
    } catch {
      /* ignore */
    }
  },

  markAdopted: (callId) =>
    set((state) => {
      const cur = state.callsById[callId];
      if (!cur) return state;
      return { callsById: { ...state.callsById, [callId]: { ...cur, adopted: true } } };
    }),

  dismissCall: (callId) =>
    set((state) => {
      const cur = state.callsById[callId];
      if (!cur) return state;
      return { callsById: { ...state.callsById, [callId]: { ...cur, dismissed: true } } };
    }),

  openWorkerInspector: (callId) => {
    set({ selectedWorkerCallId: callId });
    const ui = useUiStore.getState();
    ui.setInspectorTab("agents");
    ui.setInspectorOpen(true);
  },

  clearWorkerInspector: () => set({ selectedWorkerCallId: null }),

  openSubagentInspector: (subagentId) => {
    set({ selectedSubagentId: subagentId });
    const ui = useUiStore.getState();
    ui.setInspectorTab("agents");
    ui.setInspectorOpen(true);
  },

  clearSubagentInspector: () => set({ selectedSubagentId: null }),

  refreshBudget: async () => {
    try {
      const b = await invoke<RuntimeBudget>("list_runtime_budget");
      set({ budget: b });
    } catch {
      /* ignore */
    }
  },

  reclaimIdleWorkers: async () => {
    if (get().reclaiming) return 0;
    set({ reclaiming: true });
    try {
      const count = await invoke<number>("reclaim_idle_workers");
      await get().refreshBudget();
      return count;
    } finally {
      set({ reclaiming: false });
    }
  },

  loadConfig: async () => {
    set({ configLoading: true });
    try {
      const cfg = await invoke<BridgeConfig>("read_bridge_config");
      set({ config: cfg, configLoading: false });
      return cfg;
    } catch {
      set({ configLoading: false });
      return null;
    }
  },

  saveConfig: async (config) => {
    const saved = await invoke<BridgeConfig>("write_bridge_config", { config });
    set({ config: saved });
    return saved;
  },

  recordSessionBridgeState: (sessionId, enabled) =>
    set((state) => ({
      sessionBridgeEnabled: { ...state.sessionBridgeEnabled, [sessionId]: enabled },
    })),

  setSessionBridgeEnabled: async (sessionId, enabled) => {
    const res = await invoke<{ enabled: boolean; effectiveTiming: "next_turn" | "new_session" }>(
      "set_session_bridge_enabled",
      { sessionId, enabled },
    );
    set((state) => ({
      sessionBridgeEnabled: { ...state.sessionBridgeEnabled, [sessionId]: res.enabled },
    }));
    return res;
  },

  loadHistoryForSession: async (ownerSessionId) => {
    if (!ownerSessionId) return;
    try {
      const records = await invoke<BridgeHistoryRecord[]>("read_bridge_history", {
        ownerSessionId,
      });
      if (!Array.isArray(records) || records.length === 0) return;
      set((state) => {
        const callsById = { ...state.callsById };
        const prevOrder = [...(state.orderByOwner[ownerSessionId] ?? [])];
        const callIdsByToolCallId = { ...state.callIdsByToolCallId };
        for (const h of records) {
          if (!callsById[h.callId]) {
            callsById[h.callId] = {
              callId: h.callId,
              kind: h.kind,
              ownerSessionId: h.ownerSessionId,
              workerSessionId: h.workerSessionId,
              callerKind: h.callerKind,
              targetKind: h.targetKind,
              mode: h.mode,
              toolCallId: h.toolCallId ?? null,
              promptPreview: h.promptPreview,
              startedAt: h.startedAt,
              finishedAt: h.finishedAt,
              status: h.status,
              reply: h.reply,
              truncated: h.truncated,
              toolSummary: h.toolSummary ?? [],
              usage: h.usage ?? null,
              durationMs: h.durationMs,
              error: h.error ?? null,
            };
          }
          if (!prevOrder.includes(h.callId)) {
            prevOrder.push(h.callId);
          }
          if (h.toolCallId) {
            const list = callIdsByToolCallId[h.toolCallId] ?? [];
            if (!list.includes(h.callId)) {
              callIdsByToolCallId[h.toolCallId] = [...list, h.callId];
            }
          }
        }
        return {
          callsById,
          orderByOwner: { ...state.orderByOwner, [ownerSessionId]: prevOrder },
          callIdsByToolCallId,
        };
      });
    } catch {
      /* ignore */
    }
  },

  loadSubagentsForSession: async (ownerSessionId) => {
    if (!ownerSessionId) return;
    try {
      const [records, wakeup] = await Promise.all([
        invoke<SubagentRecord[]>("list_subagents", { sessionId: ownerSessionId }),
        invoke<WakeupStateSnapshot>("get_parent_wakeup_state", { sessionId: ownerSessionId }),
      ]);
      set((state) => ({
        ...(Array.isArray(records) && records.length > 0
          ? mergeSubagentRecords(state, records)
          : {}),
        wakeupByOwner: {
          ...state.wakeupByOwner,
          [ownerSessionId]: wakeup,
        },
      }));
    } catch {
      /* ignore */
    }
  },

  loadAllSubagents: async () => {
    try {
      const records = await invoke<SubagentRecord[]>("list_subagents", { sessionId: null });
      if (!Array.isArray(records) || records.length === 0) return;
      set((state) => mergeSubagentRecords(state, records));
    } catch {
      /* ignore */
    }
  },

  readSubagentDetail: async (subagentId, tailEvents = 50) => {
    return await invoke<SubagentDetail>("read_subagent_detail", {
      subagentId,
      tailEvents,
    });
  },

  setParentAutoWake: async (ownerSessionId, enabled) => {
    const snap = await invoke<WakeupStateSnapshot>("set_parent_auto_wake", {
      sessionId: ownerSessionId,
      enabled,
    });
    set((state) => ({
      wakeupByOwner: { ...state.wakeupByOwner, [ownerSessionId]: snap },
    }));
    return snap;
  },

  resumeParentAutoWake: async (ownerSessionId) => {
    const snap = await invoke<WakeupStateSnapshot>("resume_parent_auto_wake", {
      sessionId: ownerSessionId,
    });
    set((state) => ({
      wakeupByOwner: { ...state.wakeupByOwner, [ownerSessionId]: snap },
    }));
    return snap;
  },

  stopSubagent: async (subagentId) => {
    await invoke("stop_subagent_cmd", { subagentId });
  },

  stopAllSubagents: async (ownerSessionId) => {
    const count = await invoke<number>("stop_all_subagents", { sessionId: ownerSessionId });
    await get().loadSubagentsForSession(ownerSessionId);
    return count;
  },

  sendSubagentUserMessage: async (subagentId, message, interrupt = false) => {
    await invoke("send_subagent_user_message", {
      subagentId,
      message,
      interrupt,
    });
  },

  loadSubagentWorktreeDiff: async (subagentId) => {
    return await invoke<WorktreeDiffReport>("subagent_worktree_diff", {
      subagentId,
    });
  },

  mergeSubagentWorktree: async (subagentId, opts) => {
    return await invoke<WorktreeMergeResult>("subagent_worktree_merge", {
      subagentId,
      commitMessage: opts?.commitMessage ?? null,
      cleanupAfterMerge: opts?.cleanupAfterMerge ?? false,
    });
  },

  cleanupSubagentWorktree: async (subagentId, force = false) => {
    return await invoke<WorktreeCleanupResult>("subagent_worktree_cleanup", {
      subagentId,
      force,
    });
  },
}));
