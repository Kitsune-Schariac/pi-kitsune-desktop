// 跨 Agent 召唤 / 桥接调用与进程预算 store
import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type { AgentKind } from "../lib/agent";
import type { BridgeCallRecord, BridgeEvent, RuntimeBudget } from "../lib/bridge";
import { useSessionStore } from "./session";
import { useUiStore } from "./ui";

interface BridgeStore {
  callsById: Record<string, BridgeCallRecord>;
  /** 每个主会话对应的调用 ID 顺序列表 */
  orderByOwner: Record<string, string[]>;
  /** 检查器「代理」页签当前下钻查看的调用 ID */
  selectedWorkerCallId: string | null;
  /** 全局运行中进程预算 */
  budget: RuntimeBudget | null;
  reclaiming: boolean;

  handleEvent: (ev: BridgeEvent) => void;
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
  refreshBudget: () => Promise<void>;
  reclaimIdleWorkers: () => Promise<number>;
}

export const useBridgeStore = create<BridgeStore>((set, get) => ({
  callsById: {},
  orderByOwner: {},
  selectedWorkerCallId: null,
  budget: null,
  reclaiming: false,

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
        return {
          callsById: { ...state.callsById, [ev.callId]: rec },
          orderByOwner: { ...state.orderByOwner, [ev.ownerSessionId]: nextOrder },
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
}));
