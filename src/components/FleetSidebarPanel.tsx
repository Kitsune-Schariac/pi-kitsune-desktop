// Subagent 代理侧栏面板: 三态视图机 list → run → subsession。
// 双源融合: artifact (2s/8s 变频轮询后台产物) + stream (当前会话前台派发)。
// 全面对齐项目视觉令牌与原语: ui/Segmented · ui/EmptyHint · .live-dot · .tel-card。
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Bot, Cpu, Clock, Coins, ListChecks, ChevronRight, ChevronLeft,
  X, RefreshCw, Loader2, AlertCircle, FileText, Database, MessageSquareText,
  ChevronDown, CheckCircle2, Wrench, Lock, ArrowRight, Square, Trash2,
  GitBranch, PauseCircle, Pencil, Send, ShieldAlert, TimerOff,
} from "lucide-react";
import {
  useFleetStore, toArtifactEntry, toStreamEntry, parseSessionUuid,
  type FleetEntry, type FleetRunSummary, type FleetStepSummary,
} from "../store/fleet";
import { useSessionStore, mapHistoryEntries, type ChatEntry } from "../store/session";
import { EMPTY_SUBAGENT_IDS, useBridgeStore } from "../store/bridge";
import { AGENT_META } from "../lib/agent";
import type {
  BridgeCallRecord,
  SubagentDetail,
  SubagentMode,
  SubagentRecord,
  SubagentStatus,
} from "../lib/bridge";
import { AgentBadge } from "./AgentBadge";
import { WorktreeControls } from "./bridge/WorktreeControls";
import { Markdown } from "./Markdown";
import { useFleetStreamEntries } from "../hooks/useFleetStreamEntries";
import { buildTimeline } from "../lib/timeline";
import { TurnView } from "./timeline/TurnView";
import { StepDetail } from "./inspector/StepDetail";
import { EmptyHint, Segmented } from "./ui";

type View =
  | { kind: "fleet" }
  | { kind: "run"; dir: string }
  | { kind: "subsession"; dir: string; sessionFile: string; title: string }
  | { kind: "worker"; callId: string }
  | { kind: "subagent"; subagentId: string };

function fmtDuration(ms: number): string {
  if (!ms || ms < 0) return "0s";
  const s = Math.floor(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rs = s % 60;
  if (m < 60) return `${m}m${rs}s`;
  const h = Math.floor(m / 60);
  return `${h}h${m % 60}m`;
}

function fmtTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return `${n}`;
}

function fmtCost(n: number): string {
  if (n === 0) return "$0";
  if (n < 0.01) return `$${n.toFixed(4)}`;
  return `$${n.toFixed(2)}`;
}

function fmtTime(ms: number): string {
  if (!ms) return "—";
  return new Date(ms).toLocaleTimeString("zh-CN", { hour12: false });
}

function fmtSubagentMode(mode: SubagentMode): string {
  switch (mode) {
    case "worktree":
      return "隔离 Worktree";
    case "shared_write":
      return "共享可写";
    default:
      return "只读";
  }
}

function fmtSubagentStatus(status: SubagentStatus): string {
  switch (status) {
    case "running":
      return "运行中";
    case "idle":
      return "空闲待命";
    case "waiting_approval":
      return "待审批";
    case "completed":
      return "已完成";
    case "failed":
      return "失败";
    case "cancelled":
      return "已停止";
    case "timed_out":
      return "不活动超时";
    case "interrupted":
      return "重启中断";
    default:
      return status;
  }
}

// 状态灯: 运行中统一复用全局唯一动效 .live-dot; 失败 = err; 完成 = ok; 未知 = line-2
function StatusDot({ state, active }: { state: string; active: boolean }) {
  if (active) {
    return <span className="live-dot" />;
  }
  const t = (state || "").toLowerCase();
  if (["failed", "error", "aborted", "timed_out"].includes(t)) {
    return <span className="inline-block h-2 w-2 shrink-0 rounded-full bg-err" />;
  }
  if (["waiting_approval", "interrupted"].includes(t)) {
    return <span className="inline-block h-2 w-2 shrink-0 rounded-full bg-warn" />;
  }
  if (["complete", "completed", "success", "succeeded", "done", "idle", "ok"].includes(t)) {
    return <span className="inline-block h-2 w-2 shrink-0 rounded-full bg-ok" />;
  }
  return <span className="inline-block h-2 w-2 shrink-0 rounded-full bg-line-2" />;
}

interface Props {
  onClose?: () => void;
}

export function FleetSidebarPanel({ onClose }: Props) {
  const runs = useFleetStore((s) => s.runs);
  const loading = useFleetStore((s) => s.loading);
  const lastError = useFleetStore((s) => s.lastError);
  const refresh = useFleetStore((s) => s.refresh);
  const startPolling = useFleetStore((s) => s.startPolling);
  const stopPolling = useFleetStore((s) => s.stopPolling);
  const detail = useFleetStore((s) => s.detail);
  const detailLoading = useFleetStore((s) => s.detailLoading);
  const detailError = useFleetStore((s) => s.detailError);
  const detailDir = useFleetStore((s) => s.detailDir);
  const openRunDetail = useFleetStore((s) => s.openRunDetail);
  const closeRunDetail = useFleetStore((s) => s.closeRunDetail);
  const scope = useFleetStore((s) => s.scope);
  const setScope = useFleetStore((s) => s.setScope);
  const pendingRunDir = useFleetStore((s) => s.pendingRunDir);
  const consumePendingRunDir = useFleetStore((s) => s.consumePendingRunDir);

  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const sessionPath = useSessionStore((s) => {
    const id = s.activeSessionId;
    return id ? s.sessions[id]?.sessionPath : null;
  });
  const streamEntries = useFleetStreamEntries();

  const callsById = useBridgeStore((s) => s.callsById);
  const orderByOwner = useBridgeStore((s) => s.orderByOwner);
  const selectedWorkerCallId = useBridgeStore((s) => s.selectedWorkerCallId);
  const clearWorkerInspector = useBridgeStore((s) => s.clearWorkerInspector);
  const subagentsById = useBridgeStore((s) => s.subagentsById);
  const ownerSubagentIds = useBridgeStore((s) =>
    activeSessionId ? (s.subagentIdsByOwner[activeSessionId] ?? EMPTY_SUBAGENT_IDS) : EMPTY_SUBAGENT_IDS,
  );
  const selectedSubagentId = useBridgeStore((s) => s.selectedSubagentId);
  const clearSubagentInspector = useBridgeStore((s) => s.clearSubagentInspector);
  const loadSubagentsForSession = useBridgeStore((s) => s.loadSubagentsForSession);
  const loadAllSubagents = useBridgeStore((s) => s.loadAllSubagents);
  const stopSubagent = useBridgeStore((s) => s.stopSubagent);
  const cancelCall = useBridgeStore((s) => s.cancelCall);
  const budget = useBridgeStore((s) => s.budget);
  const reclaiming = useBridgeStore((s) => s.reclaiming);
  const refreshBudget = useBridgeStore((s) => s.refreshBudget);
  const reclaimIdleWorkers = useBridgeStore((s) => s.reclaimIdleWorkers);

  const [view, setView] = useState<View>({ kind: "fleet" });
  const [now, setNow] = useState(Date.now());

  // 消费来自「概览 · 后台任务」或「步骤详情」的直达定位请求
  useEffect(() => {
    if (!pendingRunDir) return;
    const dir = consumePendingRunDir();
    if (dir) {
      setView({ kind: "run", dir });
    }
  }, [pendingRunDir, consumePendingRunDir]);

  // 消费来自主时间线 BridgeCallCard 的「查看过程」下钻请求
  useEffect(() => {
    if (!selectedWorkerCallId) return;
    setView({ kind: "worker", callId: selectedWorkerCallId });
    clearWorkerInspector();
  }, [selectedWorkerCallId, clearWorkerInspector]);

  // 消费来自 BridgeCallCard 「接管」按钮的异步子代理下钻请求
  useEffect(() => {
    if (!selectedSubagentId) return;
    setView({ kind: "subagent", subagentId: selectedSubagentId });
    clearSubagentInspector();
  }, [selectedSubagentId, clearSubagentInspector]);

  // 初次挂载与作用域/当前会话切换时加载磁盘持久化子代理记录
  useEffect(() => {
    if (scope === "current" && activeSessionId) {
      void loadSubagentsForSession(activeSessionId);
    } else {
      void loadAllSubagents();
    }
  }, [scope, activeSessionId, loadSubagentsForSession, loadAllSubagents]);

  useEffect(() => {
    startPolling();
    void refreshBudget();
    const tick = setInterval(() => setNow(Date.now()), 1000);
    const budgetTick = setInterval(() => void refreshBudget(), 5000);
    return () => {
      stopPolling();
      clearInterval(tick);
      clearInterval(budgetTick);
    };
  }, [startPolling, stopPolling, refreshBudget]);

  useEffect(() => {
    if (view.kind === "run") {
      void openRunDetail(view.dir);
    } else {
      closeRunDetail();
    }
  }, [view, openRunDetail, closeRunDetail]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (view.kind === "subsession") {
        setView({ kind: "run", dir: view.dir });
      } else if (view.kind === "run" || view.kind === "worker" || view.kind === "subagent") {
        setView({ kind: "fleet" });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [view]);

  const bridgeCalls = useMemo<BridgeCallRecord[]>(() => {
    const list =
      scope === "current" && activeSessionId
        ? (orderByOwner[activeSessionId] ?? [])
            .map((id) => callsById[id])
            .filter((c): c is BridgeCallRecord => Boolean(c))
        : Object.values(callsById);
    return [...list].sort((a, b) => {
      if (a.status === "running" && b.status !== "running") return -1;
      if (b.status === "running" && a.status !== "running") return 1;
      return b.startedAt - a.startedAt;
    });
  }, [callsById, orderByOwner, scope, activeSessionId]);

  const asyncSubagents = useMemo<SubagentRecord[]>(() => {
    const list =
      scope === "current" && activeSessionId
        ? ownerSubagentIds
            .map((id) => subagentsById[id])
            .filter((r): r is SubagentRecord => Boolean(r))
        : Object.values(subagentsById);
    return [...list].sort((a, b) => {
      const aActive = a.status === "running" || a.status === "waiting_approval";
      const bActive = b.status === "running" || b.status === "waiting_approval";
      if (aActive && !bActive) return -1;
      if (bActive && !aActive) return 1;
      return b.updatedAtMs - a.updatedAtMs;
    });
  }, [subagentsById, ownerSubagentIds, scope, activeSessionId]);

  const activeWorkerCall =
    view.kind === "worker" ? callsById[view.callId] ?? null : null;

  const activeSubagent =
    view.kind === "subagent" ? subagentsById[view.subagentId] ?? null : null;

  const runSummary = useMemo<FleetRunSummary | null>(
    () => (view.kind === "run" ? runs.find((r) => r.dir === view.dir) ?? null : null),
    [runs, view],
  );
  const currentUuid = useMemo(() => parseSessionUuid(sessionPath), [sessionPath]);

  const merged = useMemo(() => {
    const artifactEntries = runs.map((r) =>
      toArtifactEntry(r, currentUuid !== "" && r.session_id === currentUuid),
    );
    const streamMapped = streamEntries.map((s) => toStreamEntry(s, now));
    let visible: FleetEntry[];
    const otherActive: FleetEntry[] = [];
    if (scope === "current" && currentUuid !== "") {
      visible = [...streamMapped, ...artifactEntries].filter(
        (e) => e.source === "stream" || e.isCurrentSession,
      );
      for (const e of artifactEntries) {
        if (!e.isCurrentSession && e.state === "running") otherActive.push(e);
      }
    } else {
      visible = [...streamMapped, ...artifactEntries];
    }
    visible.sort((a, b) => {
      if (a.state === "running" && b.state !== "running") return -1;
      if (b.state === "running" && a.state !== "running") return 1;
      return b.startedAt - a.startedAt;
    });
    otherActive.sort((a, b) => b.startedAt - a.startedAt);
    return { entries: visible, otherActive };
  }, [runs, streamEntries, scope, currentUuid, now]);

  // 顶部遥测汇总 (当前视角下活跃数 / 总 Token / 总花费)
  const totals = useMemo(() => {
    let activeCount = 0;
    let tokens = 0;
    let cost = 0;
    for (const e of merged.entries) {
      if (e.state === "running") activeCount += 1;
      if (e.run) {
        tokens += e.run.total_tokens;
        cost += e.run.total_cost_usd;
      }
    }
    return { activeCount, count: merged.entries.length, tokens, cost };
  }, [merged.entries]);

  const effectiveScope: "current" | "all" =
    scope === "current" && (currentUuid !== "" || !!activeSessionId) ? "current" : "all";

  return (
    <>
      {view.kind === "fleet" ? (
        <div className="shrink-0 border-b border-line">
          <div className="flex items-center justify-between gap-2 px-3 py-2">
            <Segmented
              size="sm"
              value={effectiveScope}
              onChange={(v) => setScope(v)}
              ariaLabel="子代理范围"
              options={[
                { value: "current", label: "本会话" },
                { value: "all", label: "全部" },
              ]}
            />
            <div className="flex shrink-0 items-center gap-1">
              <button
                type="button"
                onClick={() => {
                  void refresh();
                  void refreshBudget();
                  if (effectiveScope === "current" && activeSessionId) {
                    void loadSubagentsForSession(activeSessionId);
                  } else {
                    void loadAllSubagents();
                  }
                }}
                disabled={loading}
                className="grid h-7 w-7 place-items-center rounded-md text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg disabled:opacity-40"
                title="刷新代理与进程预算"
              >
                <RefreshCw className={`h-[14px] w-[14px] ${loading ? "animate-spin" : ""}`} />
              </button>
              {onClose && (
                <button
                  type="button"
                  onClick={onClose}
                  className="grid h-7 w-7 place-items-center rounded-md text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
                  title="收起"
                >
                  <X className="h-4 w-4" />
                </button>
              )}
            </div>
          </div>

          {/* 进程预算条：运行中进程 N/10 + 一键回收空闲 Worker */}
          {budget && (
            <div className="flex items-center justify-between gap-2 border-t border-line bg-well/40 px-3 py-2 text-meta tabular-nums text-fg-3">
              <span>
                运行中进程{" "}
                <b className={`font-mono font-medium ${budget.activeCount >= budget.maxCount ? "text-warn" : "text-fg"}`}>
                  {budget.activeCount}/{budget.maxCount}
                </b>
                {budget.idleWorkerCount > 0 && (
                  <span className="ml-2 text-fg-4">({budget.idleWorkerCount} 空闲)</span>
                )}
              </span>
              <button
                type="button"
                disabled={reclaiming || budget.idleWorkerCount === 0}
                onClick={() => void reclaimIdleWorkers()}
                className="inline-flex h-6 items-center gap-1 rounded px-2 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg disabled:cursor-not-allowed disabled:opacity-40"
                title="回收全部空闲的跨 Agent Worker 进程"
              >
                <Trash2 className="h-3 w-3" />
                回收空闲
              </button>
            </div>
          )}

          {/* 顶部汇总遥测条 */}
          {totals.count > 0 && (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line bg-well/60 px-3 py-2 text-meta tabular-nums text-fg-3">
              <span className="flex items-center gap-1">
                {totals.activeCount > 0 && <span className="live-dot" />}
                <span>
                  <b className="font-mono font-medium text-fg">{totals.activeCount}</b> 活跃
                </span>
              </span>
              <span>
                共 <b className="font-mono font-medium text-fg-2">{totals.count}</b> 次
              </span>
              {totals.tokens > 0 && (
                <span className="font-mono text-fg-2">{fmtTokens(totals.tokens)} tok</span>
              )}
              {totals.cost > 0 && (
                <span className="ml-auto font-mono font-medium text-fg">
                  {fmtCost(totals.cost)}
                </span>
              )}
            </div>
          )}
        </div>
      ) : view.kind === "subagent" ? (
        <div className="shrink-0 border-b border-line">
          <div className="flex items-center gap-2 px-3 py-2">
            <button
              type="button"
              onClick={() => setView({ kind: "fleet" })}
              className="flex items-center rounded-md p-1 text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
              title="返回代理列表 (Esc)"
            >
              <ChevronLeft className="h-4 w-4" />
            </button>
            {activeSubagent ? (
              <div className="flex min-w-0 flex-1 items-center gap-2">
                <StatusDot
                  state={activeSubagent.status}
                  active={activeSubagent.status === "running"}
                />
                <AgentBadge kind={activeSubagent.target} size="sm" />
                <span className="truncate text-label font-medium text-fg">
                  {activeSubagent.role || AGENT_META[activeSubagent.target]?.label || activeSubagent.target}
                </span>
                {(activeSubagent.status === "running" ||
                  activeSubagent.status === "waiting_approval") && (
                  <button
                    type="button"
                    onClick={() => void stopSubagent(activeSubagent.subagentId)}
                    className="ml-auto inline-flex h-6 items-center gap-1 rounded bg-[color-mix(in_srgb,var(--err)_12%,transparent)] px-2 text-meta text-err hover:bg-[color-mix(in_srgb,var(--err)_20%,transparent)]"
                    title="停止并销毁该子代理运行实例"
                  >
                    <Square className="h-[10px] w-[10px] fill-current" />
                    停止
                  </button>
                )}
              </div>
            ) : (
              <span className="text-meta text-fg-3">子代理不存在</span>
            )}
          </div>
          {activeSubagent && (
            <div className="flex flex-wrap items-center gap-2 bg-well px-3 py-1.5 text-meta text-fg-3">
              <span className="inline-flex items-center gap-1">
                {activeSubagent.mode === "read_only" ? (
                  <Lock className="h-3 w-3 shrink-0" />
                ) : (
                  <Pencil className="h-3 w-3 shrink-0 text-warn" />
                )}
                {fmtSubagentMode(activeSubagent.mode)}
              </span>
              <span>· {fmtSubagentStatus(activeSubagent.status)}</span>
              {activeSubagent.turnCount > 0 && (
                <span className="font-mono">· 第 {activeSubagent.turnCount} 轮</span>
              )}
              <span className="ml-auto font-mono text-fg-4">
                {activeSubagent.subagentId.slice(0, 8)}
              </span>
            </div>
          )}
        </div>
      ) : view.kind === "worker" ? (
        <div className="shrink-0 border-b border-line">
          <div className="flex items-center gap-2 px-3 py-2">
            <button
              type="button"
              onClick={() => setView({ kind: "fleet" })}
              className="flex items-center rounded-md p-1 text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
              title="返回代理列表 (Esc)"
            >
              <ChevronLeft className="h-4 w-4" />
            </button>
            {activeWorkerCall ? (
              <div className="flex min-w-0 flex-1 items-center gap-2">
                <StatusDot
                  state={activeWorkerCall.status}
                  active={activeWorkerCall.status === "running"}
                />
                <AgentBadge kind={activeWorkerCall.callerKind} size="sm" />
                <ArrowRight className="h-3 w-3 shrink-0 text-fg-4" />
                <AgentBadge kind={activeWorkerCall.targetKind} size="sm" />
                <span className="truncate text-label font-medium text-fg">
                  {AGENT_META[activeWorkerCall.targetKind]?.label ?? activeWorkerCall.targetKind}
                </span>
                {activeWorkerCall.status === "running" && (
                  <button
                    type="button"
                    onClick={() => void cancelCall(activeWorkerCall.callId)}
                    className="ml-auto inline-flex h-6 items-center gap-1 rounded bg-[color-mix(in_srgb,var(--err)_12%,transparent)] px-2 text-meta text-err hover:bg-[color-mix(in_srgb,var(--err)_20%,transparent)]"
                  >
                    <Square className="h-[10px] w-[10px] fill-current" />
                    停止
                  </button>
                )}
              </div>
            ) : (
              <span className="text-meta text-fg-3">调用记录不存在</span>
            )}
          </div>
          {activeWorkerCall && (
            <div className="flex items-center gap-2 bg-well px-3 py-2 text-meta text-fg-3">
              <Lock className="h-3 w-3 shrink-0" />
              <span>
                {activeWorkerCall.kind === "summon" ? "显式只读召唤" : "跨 Agent 桥接咨询"} · 实时过程
              </span>
              <span className="ml-auto font-mono tabular-nums">
                {fmtDuration(
                  activeWorkerCall.status === "running"
                    ? Math.max(0, now - activeWorkerCall.startedAt)
                    : activeWorkerCall.durationMs ?? 0,
                )}
              </span>
            </div>
          )}
        </div>
      ) : view.kind === "run" ? (
        <div className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-2">
          <button
            type="button"
            onClick={() => setView({ kind: "fleet" })}
            className="flex items-center rounded-md p-1 text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
            title="返回代理列表 (Esc)"
          >
            <ChevronLeft className="h-4 w-4" />
          </button>
          {runSummary ? (
            <div className="flex min-w-0 flex-1 items-center gap-2">
              <StatusDot state={runSummary.state} active={runSummary.active} />
              <span className="truncate font-mono text-label font-medium text-fg" title={runSummary.run_id}>
                {runSummary.run_id.slice(0, 8)}
              </span>
              <span className="shrink-0 rounded-sm bg-well px-1 text-meta text-fg-3">
                {runSummary.mode}
              </span>
              <span className="shrink-0 text-meta text-fg-4">· {runSummary.state}</span>
            </div>
          ) : (
            <span className="text-meta text-fg-3">任务已结束或产物已被清理</span>
          )}
        </div>
      ) : (
        <div className="shrink-0 border-b border-line">
          <div className="flex items-center gap-2 px-3 py-2">
            <button
              type="button"
              onClick={() => setView({ kind: "run", dir: view.dir })}
              className="flex items-center rounded-md p-1 text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
              title="返回任务详情 (Esc)"
            >
              <ChevronLeft className="h-4 w-4" />
            </button>
            <span className="flex min-w-0 flex-1 items-center gap-2 text-label font-medium text-fg">
              <FileText className="h-[14px] w-[14px] shrink-0 text-fg-3" />
              <span className="truncate" title={view.title}>{view.title}</span>
            </span>
          </div>
          <div className="flex items-center gap-2 bg-well px-3 py-2 text-meta text-fg-2">
            <AlertCircle className="h-3 w-3 shrink-0" />
            子代理会话 · 只读视图
          </div>
        </div>
      )}

      {view.kind === "subagent" ? (
        <SubagentDetailView subagentId={view.subagentId} subagent={activeSubagent} />
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto">
          {view.kind === "fleet" ? (
            <FleetList
              entries={merged.entries}
              otherActive={merged.otherActive}
              bridgeCalls={bridgeCalls}
              asyncSubagents={asyncSubagents}
              scope={effectiveScope}
              lastError={lastError}
              now={now}
              onOpenRun={(dir) => setView({ kind: "run", dir })}
              onOpenWorker={(callId) => setView({ kind: "worker", callId })}
              onOpenSubagent={(subagentId) => setView({ kind: "subagent", subagentId })}
            />
          ) : view.kind === "worker" ? (
            <WorkerLiveView call={activeWorkerCall} />
          ) : view.kind === "run" ? (
            <RunDetail
              summary={runSummary}
              detail={detail}
              detailLoading={detailLoading}
              detailError={detailError}
              detailMatches={detailDir === view.dir}
              now={now}
              onOpenSubsession={(sessionFile, title) =>
                setView({ kind: "subsession", dir: view.dir, sessionFile, title })
              }
            />
          ) : (
            <SubSessionView sessionFile={view.sessionFile} />
          )}
        </div>
      )}
    </>
  );
}

export { FleetSidebarPanel as SubagentSidebarPanel };

function FleetList({
  entries,
  otherActive,
  bridgeCalls,
  asyncSubagents,
  scope,
  lastError,
  now,
  onOpenRun,
  onOpenWorker,
  onOpenSubagent,
}: {
  entries: FleetEntry[];
  otherActive: FleetEntry[];
  bridgeCalls: BridgeCallRecord[];
  asyncSubagents: SubagentRecord[];
  scope: "current" | "all";
  lastError: string | null;
  now: number;
  onOpenRun: (dir: string) => void;
  onOpenWorker: (callId: string) => void;
  onOpenSubagent: (subagentId: string) => void;
}) {
  if (
    entries.length === 0 &&
    otherActive.length === 0 &&
    bridgeCalls.length === 0 &&
    asyncSubagents.length === 0 &&
    !lastError
  ) {
    return (
      <div className="p-4">
        <EmptyHint
          icon={<Bot className="h-5 w-5" />}
          title={scope === "current" ? "本会话暂无代理协作记录" : "暂无代理或召唤任务"}
        >
          {scope === "current"
            ? "在输入框 @伙伴 召唤外部 Agent，或主会话派发异步子代理后会在此实时呈现"
            : "未发现子代理运行产物或跨 Agent 召唤记录"}
        </EmptyHint>
      </div>
    );
  }
  const active = entries.filter((e) => e.state === "running");
  const history = entries.filter((e) => e.state !== "running").slice(0, 15);
  const historyTotal = entries.length - active.length;

  return (
    <div className="space-y-3 p-3">
      {asyncSubagents.length > 0 && (
        <section className="space-y-2">
          <div className="px-1 text-meta font-semibold uppercase tracking-wide text-fg-4">
            异步子代理 ({asyncSubagents.length})
          </div>
          <div className="space-y-2">
            {asyncSubagents.slice(0, 30).map((sub) => {
              const isRunning = sub.status === "running";
              const summary = sub.lastError || sub.latestOutput || "";
              return (
                <button
                  key={sub.subagentId}
                  type="button"
                  onClick={() => onOpenSubagent(sub.subagentId)}
                  className="tel-card flex w-full flex-col gap-1.5 text-left transition-colors duration-fast ease-out hover:border-line-2"
                >
                  <div className="flex items-center gap-2">
                    <StatusDot state={sub.status} active={isRunning} />
                    <AgentBadge kind={sub.target} size="sm" />
                    <span className="truncate text-label font-medium text-fg">
                      {sub.role || AGENT_META[sub.target]?.label || sub.target}
                    </span>
                    {sub.turnCount > 0 && (
                      <span className="shrink-0 rounded bg-well px-1.5 py-0.5 font-mono text-meta text-fg-3">
                        第 {sub.turnCount} 轮
                      </span>
                    )}
                    <span className="ml-auto shrink-0 text-meta text-fg-4">
                      {fmtSubagentStatus(sub.status)}
                    </span>
                  </div>
                  <div className="flex items-center gap-2 text-meta text-fg-4">
                    <span className="inline-flex items-center gap-1">
                      {sub.mode === "read_only" ? (
                        <Lock className="h-3 w-3" />
                      ) : sub.mode === "worktree" ? (
                        <GitBranch className="h-3 w-3 text-accent" />
                      ) : (
                        <Pencil className="h-3 w-3 text-warn" />
                      )}
                      {fmtSubagentMode(sub.mode)}
                    </span>
                    {sub.branch && (
                      <span className="truncate font-mono text-fg-3" title={sub.branch}>
                        {sub.branch}
                      </span>
                    )}
                    {sub.lastDurationMs != null && sub.lastDurationMs > 0 && (
                      <span className="font-mono tabular-nums">{fmtDuration(sub.lastDurationMs)}</span>
                    )}
                    <span className="ml-auto font-mono">{fmtTime(sub.updatedAtMs)}</span>
                  </div>
                  {summary && (
                    <div className="truncate text-meta text-fg-3" title={summary}>
                      {summary}
                    </div>
                  )}
                </button>
              );
            })}
          </div>
        </section>
      )}

      {bridgeCalls.length > 0 && (
        <section className="space-y-2">
          <div className="px-1 text-meta font-semibold uppercase tracking-wide text-fg-4">
            跨 Agent 召唤 / 桥接 ({bridgeCalls.length})
          </div>
          <div className="space-y-2">
            {bridgeCalls.slice(0, 20).map((call) => {
              const running = call.status === "running";
              const dur = running ? Math.max(0, now - call.startedAt) : call.durationMs ?? 0;
              return (
                <button
                  key={call.callId}
                  type="button"
                  onClick={() => onOpenWorker(call.callId)}
                  className="tel-card flex w-full flex-col gap-2 text-left transition-colors duration-fast ease-out hover:border-line-2"
                >
                  <div className="flex items-center gap-2">
                    <StatusDot state={call.status} active={running} />
                    <AgentBadge kind={call.callerKind} size="sm" />
                    <ArrowRight className="h-3 w-3 shrink-0 text-fg-4" />
                    <AgentBadge kind={call.targetKind} size="sm" />
                    <span className="truncate text-label font-medium text-fg">
                      {AGENT_META[call.targetKind]?.label ?? call.targetKind}
                    </span>
                    <span className="ml-auto shrink-0 font-mono text-meta tabular-nums text-fg-3">
                      {fmtDuration(dur)}
                    </span>
                  </div>
                  {call.promptPreview && (
                    <div className="truncate text-meta text-fg-3" title={call.promptPreview}>
                      {call.promptPreview}
                    </div>
                  )}
                </button>
              );
            })}
          </div>
        </section>
      )}

      {lastError && (
        <div className="flex items-center gap-2 rounded-md bg-well px-3 py-2 text-meta text-fg-3">
          <AlertCircle className="h-3 w-3 shrink-0" />
          产物目录不可达 · 已降级为空
        </div>
      )}

      {active.length > 0 && (
        <section className="space-y-2">
          <div className="px-1 text-meta font-semibold uppercase tracking-wide text-fg-4">
            运行中 ({active.length})
          </div>
          {active.map((e) => (
            <FleetEntryCard key={e.key} entry={e} now={now} onOpenRun={onOpenRun} />
          ))}
        </section>
      )}

      {history.length > 0 && (
        <section>
          <div className="mb-1 px-1 text-meta font-semibold uppercase tracking-wide text-fg-4">
            历史 ({history.length}{historyTotal > 15 ? ` / ${historyTotal}` : ""})
          </div>
          <div className="overflow-hidden rounded-md border border-edge bg-card">
            {history.map((e, idx) => (
              <div key={e.key} className={idx > 0 ? "border-t border-line" : ""}>
                <FleetEntryRow entry={e} onOpenRun={onOpenRun} />
              </div>
            ))}
          </div>
        </section>
      )}

      {otherActive.length > 0 && (
        <OtherActiveFold entries={otherActive} now={now} onOpenRun={onOpenRun} />
      )}
    </div>
  );
}

function FleetEntryCard({
  entry, now, onOpenRun,
}: {
  entry: FleetEntry;
  now: number;
  onOpenRun: (dir: string) => void;
}) {
  if (entry.source === "artifact" && entry.run) {
    return <RunCard run={entry.run} now={now} active onOpen={onOpenRun} />;
  }
  return <StreamCard entry={entry} />;
}

function FleetEntryRow({
  entry, onOpenRun,
}: {
  entry: FleetEntry;
  onOpenRun: (dir: string) => void;
}) {
  if (entry.source === "artifact" && entry.run) {
    return <RunRow run={entry.run} onOpen={onOpenRun} />;
  }
  return <StreamRow entry={entry} />;
}

function StreamDrawer({ entry, expanded }: { entry: FleetEntry; expanded: boolean }) {
  const call = entry.call;
  if (!call || !expanded) return null;
  return (
    <div className="mt-2 space-y-2 border-t border-line pt-2">
      <div>
        <div className="mb-1 text-meta font-medium uppercase tracking-wide text-fg-4">Prompt</div>
        <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-sm bg-well p-2 font-mono text-meta leading-relaxed text-fg-2">
          {call.fullPrompt || "—"}
        </pre>
      </div>
      {call.fullResult && (
        <div>
          <div className="mb-1 text-meta font-medium uppercase tracking-wide text-fg-4">结果</div>
          <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-sm bg-well p-2 font-mono text-meta leading-relaxed text-fg-2">
            {call.fullResult}
          </pre>
        </div>
      )}
    </div>
  );
}

function StreamCard({ entry }: { entry: FleetEntry }) {
  const [expanded, setExpanded] = useState(false);
  const call = entry.call!;
  return (
    <div className="tel-card">
      <button
        type="button"
        onClick={() => setExpanded(!expanded)}
        className="flex w-full items-center gap-2 text-left"
      >
        <StatusDot state={entry.state} active={entry.state === "running"} />
        <span title="对话派发" className="shrink-0">
          <MessageSquareText className="h-[14px] w-[14px] text-fg-3" />
        </span>
        <span className="min-w-0 flex-1 truncate text-label font-medium text-fg">{call.agent}</span>
        <span className="shrink-0 font-mono text-meta tabular-nums text-fg-3">
          {entry.durationMs != null ? fmtDuration(entry.durationMs) : "—"}
        </span>
        {expanded ? (
          <ChevronDown className="h-3 w-3 shrink-0 text-fg-4" />
        ) : (
          <ChevronRight className="h-3 w-3 shrink-0 text-fg-4" />
        )}
      </button>
      <div className="mt-1 truncate text-meta text-fg-3" title={call.prompt}>
        {call.prompt || (entry.state === "running" ? "运行中…" : "—")}
      </div>
      <StreamDrawer entry={entry} expanded={expanded} />
    </div>
  );
}

function StreamRow({ entry }: { entry: FleetEntry }) {
  const [expanded, setExpanded] = useState(false);
  const call = entry.call!;
  return (
    <div className="flex flex-col">
      <button
        type="button"
        onClick={() => setExpanded(!expanded)}
        className="flex w-full items-center gap-2 px-3 py-2 text-left text-meta transition-colors duration-fast ease-out hover:bg-hover"
      >
        <StatusDot state={entry.state} active={false} />
        <span title="对话派发" className="shrink-0">
          <MessageSquareText className="h-3 w-3 text-fg-4" />
        </span>
        <span className="min-w-0 flex-1 truncate font-medium text-fg-2">{call.agent}</span>
        <span className="shrink-0 font-mono tabular-nums text-fg-4">
          {entry.durationMs != null ? fmtDuration(entry.durationMs) : "—"}
        </span>
        {expanded ? (
          <ChevronDown className="h-3 w-3 shrink-0 text-fg-4" />
        ) : (
          <ChevronRight className="h-3 w-3 shrink-0 text-fg-4" />
        )}
      </button>
      {expanded && (
        <div className="px-3 pb-2">
          <StreamDrawer entry={entry} expanded />
        </div>
      )}
    </div>
  );
}

function OtherActiveFold({
  entries, now, onOpenRun,
}: {
  entries: FleetEntry[];
  now: number;
  onOpenRun: (dir: string) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  if (entries.length === 0) return null;
  return (
    <div className="overflow-hidden rounded-md border border-edge bg-card">
      <button
        type="button"
        onClick={() => setExpanded(!expanded)}
        className="flex w-full items-center gap-2 px-3 py-2 text-left text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover"
      >
        <ChevronRight
          className={`h-3 w-3 shrink-0 transition-transform duration-base ease-swift ${
            expanded ? "rotate-90" : ""
          }`}
        />
        <span className="live-dot" />
        <span>其他会话 {entries.length} 个代理运行中</span>
      </button>
      {expanded && (
        <div className="border-t border-line py-1">
          {entries.map((e) => (
            <button
              key={e.key}
              type="button"
              onClick={() => e.run && onOpenRun(e.run.dir)}
              className="flex w-full items-center gap-2 px-3 py-1 text-left text-meta transition-colors duration-fast ease-out hover:bg-hover"
            >
              <Database className="h-3 w-3 shrink-0 text-fg-4" />
              <span className="min-w-0 flex-1 truncate text-fg-2">{e.agent}</span>
              <span className="shrink-0 font-mono tabular-nums text-fg-4">
                {e.run
                  ? fmtDuration(e.run.active ? Math.max(0, now - e.run.started_at) : e.run.duration_ms)
                  : "—"}
              </span>
              <span className="shrink-0 truncate text-fg-4" title={e.run?.cwd}>
                {e.run?.cwd.split(/[\\/]/).pop()}
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function RunCard({
  run, now, active, onOpen,
}: {
  run: FleetRunSummary;
  now: number;
  active: boolean;
  onOpen: (dir: string) => void;
}) {
  const liveDur = active ? Math.max(0, now - run.started_at) : run.duration_ms;
  const currentStep = run.steps[run.current_step] ?? run.steps[run.steps.length - 1] ?? null;
  const lastOutput = currentStep?.recent_output?.[currentStep.recent_output.length - 1];
  const activeTools = currentStep?.active_tools ?? [];

  return (
    <button
      type="button"
      onClick={() => onOpen(run.dir)}
      className="tel-card flex w-full flex-col gap-2 text-left transition-colors duration-fast ease-out hover:border-line-2"
    >
      <div className="flex items-center gap-2">
        <StatusDot state={run.state} active={run.active} />
        <span className="flex min-w-0 flex-1 items-center gap-1 text-label font-medium text-fg">
          <span title="后台任务产物" className="shrink-0">
            <Database className="h-[13px] w-[13px] text-fg-3" />
          </span>
          <span className="truncate">{currentStep?.agent || run.run_id.slice(0, 8)}</span>
        </span>
        <span className="shrink-0 font-mono text-meta tabular-nums text-fg-3">
          {fmtDuration(liveDur)}
        </span>
      </div>

      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-meta text-fg-3">
        {currentStep?.model && (
          <span className="flex items-center gap-1 truncate">
            <Cpu className="h-3 w-3 shrink-0" />
            <span className="truncate font-mono">{currentStep.model.split("/").pop()}</span>
          </span>
        )}
        {run.steps.length > 1 && (
          <span className="flex items-center gap-1 tabular-nums">
            <ListChecks className="h-3 w-3 shrink-0" />
            {run.current_step + 1}/{run.steps.length}
          </span>
        )}
        {run.total_tokens > 0 && (
          <span className="font-mono tabular-nums">{fmtTokens(run.total_tokens)} tok</span>
        )}
        {run.total_cost_usd > 0 && (
          <span className="flex items-center gap-1 font-mono tabular-nums">
            <Coins className="h-3 w-3 shrink-0" />
            {fmtCost(run.total_cost_usd)}
          </span>
        )}
      </div>

      {active && activeTools.length > 0 && (
        <div className="flex flex-wrap items-center gap-1">
          {activeTools.slice(0, 3).map((t, i) => (
            <span
              key={i}
              className={`flex max-w-full items-center gap-1 rounded-sm px-2 py-1 text-meta ${
                t.done ? "bg-well text-fg-4" : "bg-accent-soft text-fg"
              }`}
              title={`${t.name} ${t.summary}`}
            >
              {t.done ? (
                <CheckCircle2 className="h-3 w-3 shrink-0 text-ok" />
              ) : (
                <Wrench className="h-3 w-3 shrink-0 text-fg-3" />
              )}
              <span className="truncate font-mono">{t.name}</span>
              {t.summary && (
                <span className="truncate font-mono text-fg-3">{t.summary}</span>
              )}
            </span>
          ))}
          {activeTools.length > 3 && (
            <span className="rounded-sm bg-well px-2 py-1 font-mono text-meta text-fg-4">
              +{activeTools.length - 3}
            </span>
          )}
        </div>
      )}

      {lastOutput && (
        <div className="truncate rounded-sm bg-well px-2 py-1 font-mono text-meta text-fg-3" title={lastOutput}>
          {lastOutput}
        </div>
      )}
      {run.error && (
        <div className="truncate text-meta text-err" title={run.error}>
          {run.error}
        </div>
      )}
    </button>
  );
}

function RunRow({ run, onOpen }: { run: FleetRunSummary; onOpen: (dir: string) => void }) {
  const lastStep = run.steps[run.steps.length - 1] ?? null;
  return (
    <button
      type="button"
      onClick={() => onOpen(run.dir)}
      className="flex w-full items-center gap-2 px-3 py-2 text-left text-meta transition-colors duration-fast ease-out hover:bg-hover"
    >
      <StatusDot state={run.state} active={false} />
      <span className="flex min-w-0 flex-1 items-center gap-1 truncate text-fg-2">
        <span title="后台任务产物" className="shrink-0">
          <Database className="h-3 w-3 text-fg-4" />
        </span>
        <span className="truncate font-medium">
          {lastStep?.agent || run.run_id.slice(0, 8)}
        </span>
      </span>
      {run.total_cost_usd > 0 && (
        <span className="shrink-0 font-mono tabular-nums text-fg-4">
          {fmtCost(run.total_cost_usd)}
        </span>
      )}
      <span className="shrink-0 font-mono tabular-nums text-fg-3">
        {fmtDuration(run.duration_ms)}
      </span>
    </button>
  );
}

function RunDetail({
  summary, detail, detailLoading, detailError, detailMatches, now, onOpenSubsession,
}: {
  summary: FleetRunSummary | null;
  detail: { status: Record<string, unknown>; events: Record<string, unknown>[] } | null;
  detailLoading: boolean;
  detailError: string | null;
  detailMatches: boolean;
  now: number;
  onOpenSubsession: (sessionFile: string, title: string) => void;
}) {
  if (!summary) {
    return <Hint icon={<Loader2 className="h-4 w-4 animate-spin text-accent" />} text="加载任务详情…" />;
  }
  if (detailError) {
    return <p className="px-4 py-6 text-body text-err">{detailError}</p>;
  }
  const events = detailMatches ? detail?.events ?? [] : [];

  return (
    <div>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-b border-line bg-well/60 px-3 py-2 text-meta text-fg-2">
        <span className="flex items-center gap-1 tabular-nums">
          <Clock className="h-3 w-3 text-fg-3" />
          {fmtDuration(summary.active ? Math.max(0, now - summary.started_at) : summary.duration_ms)}
        </span>
        {summary.total_tokens > 0 && (
          <span className="font-mono tabular-nums">{fmtTokens(summary.total_tokens)} tok</span>
        )}
        {summary.total_cost_usd > 0 && (
          <span className="flex items-center gap-1 font-mono tabular-nums">
            <Coins className="h-3 w-3 text-fg-3" />
            {fmtCost(summary.total_cost_usd)}
          </span>
        )}
        <span className="tabular-nums text-fg-3">{summary.turn_count} 轮</span>
        <span className="tabular-nums text-fg-3">{summary.tool_count} 工具</span>
        <span className="truncate font-mono text-fg-4" title={summary.cwd}>
          {summary.cwd.split(/[\\/]/).pop()}
        </span>
      </div>

      {summary.error && (
        <div className="flex items-start gap-2 border-b border-line bg-well px-3 py-2 text-meta text-err">
          <AlertCircle className="mt-[2px] h-[14px] w-[14px] shrink-0" />
          <span className="whitespace-pre-line">{summary.error}</span>
        </div>
      )}

      {summary.steps.length === 0 ? (
        <Hint text="暂无步骤数据" />
      ) : (
        <div className="space-y-2 p-3">
          {summary.steps.map((step, i) => (
            <StepCard
              key={i}
              index={i}
              step={step}
              runSessionFile={summary.session_file}
              active={summary.active && i === summary.current_step}
              onOpenSubsession={onOpenSubsession}
            />
          ))}
        </div>
      )}

      {events.length > 0 && (
        <div className="border-t border-line px-3 py-2">
          <div className="mb-1 text-meta font-semibold uppercase tracking-wide text-fg-4">
            事件流 ({events.length})
          </div>
          <div className="space-y-1 font-mono text-meta text-fg-3">
            {events.map((ev, i) => {
              const type = String(ev.type ?? "");
              const ts = ev.ts as number | undefined;
              return (
                <div key={i} className="flex gap-2">
                  <span className="shrink-0 tabular-nums text-fg-4">{ts ? fmtTime(ts) : "—"}</span>
                  <span className="truncate text-fg-2" title={type}>{type}</span>
                </div>
              );
            })}
          </div>
        </div>
      )}
      {detailLoading && !detailMatches && (
        <Hint icon={<Loader2 className="h-4 w-4 animate-spin text-accent" />} text="加载事件流…" />
      )}
    </div>
  );
}

function StepCard({
  index, step, runSessionFile, active, onOpenSubsession,
}: {
  index: number;
  step: FleetStepSummary;
  runSessionFile: string;
  active: boolean;
  onOpenSubsession: (sessionFile: string, title: string) => void;
}) {
  const outRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (outRef.current) outRef.current.scrollTop = outRef.current.scrollHeight;
  }, [step.recent_output]);

  const sessionFile = step.session_file || runSessionFile;
  const canDrill = !!sessionFile;

  return (
    <div className="tel-card">
      <div className="flex items-center gap-2">
        <span className="shrink-0 font-mono text-meta tabular-nums text-fg-4">#{index + 1}</span>
        <StatusDot state={step.status} active={active} />
        <span className="flex min-w-0 flex-1 items-center gap-1 text-label font-medium text-fg">
          <Bot className="h-[13px] w-[13px] shrink-0 text-fg-3" />
          <span className="truncate">{step.agent || "(未命名)"}</span>
        </span>
        <span className="shrink-0 text-meta text-fg-4">{step.status}</span>
      </div>

      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-meta text-fg-3">
        {step.model && (
          <span className="flex items-center gap-1">
            <Cpu className="h-3 w-3" />
            <span className="truncate font-mono">{step.model.split("/").pop()}</span>
          </span>
        )}
        <span className="flex items-center gap-1 font-mono tabular-nums">
          <Clock className="h-3 w-3" />
          {fmtDuration(step.duration_ms)}
        </span>
        {step.tokens > 0 && (
          <span className="font-mono tabular-nums">{fmtTokens(step.tokens)} tok</span>
        )}
      </div>

      {step.error && (
        <div className="mt-1 text-meta text-err" title={step.error}>
          {step.error}
        </div>
      )}

      {step.recent_output.length > 0 && (
        <div
          ref={outRef}
          className="mt-2 max-h-32 overflow-y-auto rounded-sm bg-well p-2 font-mono text-meta leading-relaxed text-fg-2"
        >
          {step.recent_output.map((line, i) => (
            <div key={i} className="whitespace-pre-wrap break-all">{line}</div>
          ))}
        </div>
      )}

      {canDrill && (
        <button
          type="button"
          onClick={() => onOpenSubsession(sessionFile!, `${step.agent || "subagent"} 子会话`)}
          className="mt-2 inline-flex items-center gap-1 rounded-sm px-2 py-1 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
          title="查看完整子会话 (只读)"
        >
          <FileText className="h-3 w-3" />
          查看只读子会话
          <ChevronRight className="h-3 w-3" />
        </button>
      )}

      {/* 递归渲染嵌套子代理编排树 */}
      {step.children.length > 0 && (
        <div className="mt-3 ml-2 space-y-2 border-l-2 border-line-2 pl-3">
          {step.children.map((c, ci) => (
            <StepCard
              key={ci}
              index={ci}
              step={c}
              runSessionFile={runSessionFile}
              active={false}
              onOpenSubsession={onOpenSubsession}
            />
          ))}
        </div>
      )}
    </div>
  );
}

function SubSessionView({ sessionFile }: { sessionFile: string }) {
  const [entries, setEntries] = useState<ChatEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [openStepId, setOpenStepId] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setEntries(null);
    setError(null);
    setOpenStepId(null);
    invoke<unknown[]>("read_session_entries_public", { sessionPath: sessionFile })
      .then((raw) => {
        if (!cancelled) setEntries(mapHistoryEntries(raw));
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      });
    return () => { cancelled = true; };
  }, [sessionFile]);

  const handleStepClick = useCallback((entry: ChatEntry) => {
    setOpenStepId((cur) => (cur === entry.id ? null : entry.id));
  }, []);

  if (error) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-2 px-6 py-12 text-center">
        <AlertCircle className="h-6 w-6 text-err" />
        <p className="text-body text-err">{error}</p>
        <p className="text-meta text-fg-3">子会话文件可能已被清理</p>
      </div>
    );
  }
  if (!entries) {
    return <Hint icon={<Loader2 className="h-4 w-4 animate-spin text-accent" />} text="读取子会话…" />;
  }
  if (entries.length === 0) {
    return <Hint text="子会话无消息" />;
  }
  return (
    <div className="fs-session">
      <SubSessionTimeline
        entries={entries}
        openStepId={openStepId}
        onStepClick={handleStepClick}
        onCollapse={() => setOpenStepId(null)}
      />
    </div>
  );
}

function SubagentDetailView({
  subagentId,
  subagent,
}: {
  subagentId: string;
  subagent: SubagentRecord | null;
}) {
  const readSubagentDetail = useBridgeStore((s) => s.readSubagentDetail);
  const sendSubagentUserMessage = useBridgeStore((s) => s.sendSubagentUserMessage);
  const notify = useSessionStore((s) => s.notify);
  const workerSession = useSessionStore((s) =>
    subagent?.workerSessionId ? s.sessions[subagent.workerSessionId] ?? null : null,
  );

  const [detail, setDetail] = useState<SubagentDetail | null>(null);
  const [loadingDetail, setLoadingDetail] = useState(false);
  const [openStepId, setOpenStepId] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [interruptCurrent, setInterruptCurrent] = useState(false);
  const [sending, setSending] = useState(false);

  const loadDetail = useCallback(async () => {
    setLoadingDetail(true);
    try {
      const res = await readSubagentDetail(subagentId, 30);
      setDetail(res);
    } catch {
      /* 忽略旧缓存或未落盘提示 */
    } finally {
      setLoadingDetail(false);
    }
  }, [subagentId, readSubagentDetail]);

  useEffect(() => {
    void loadDetail();
  }, [loadDetail, subagent?.updatedAtMs]);

  const handleStepClick = useCallback((entry: ChatEntry) => {
    setOpenStepId((cur) => (cur === entry.id ? null : entry.id));
  }, []);

  if (!subagent) {
    return (
      <div className="min-h-0 flex-1 overflow-y-auto">
        <Hint text="子代理记录不存在或已移除" />
      </div>
    );
  }

  const liveEntries = workerSession?.entries ?? [];
  const canSendMessage = subagent.status !== "cancelled";
  const outputText = detail?.fullOutput || subagent.latestOutput;

  const handleSend = async () => {
    const msg = draft.trim();
    if (!msg || sending) return;
    setSending(true);
    try {
      await sendSubagentUserMessage(subagent.subagentId, msg, interruptCurrent);
      setDraft("");
      setInterruptCurrent(false);
      await loadDetail();
    } catch (e) {
      notify(`发送子代理干预指令失败: ${String(e)}`, "error");
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="min-h-0 flex-1 overflow-y-auto">
        {subagent.status === "waiting_approval" && (
          <div className="flex items-center gap-2 border-b border-line bg-[color-mix(in_srgb,var(--warn)_10%,transparent)] px-3 py-2 text-meta text-warn">
            <ShieldAlert className="h-3.5 w-3.5 shrink-0" />
            子代理正在等待主线卡片内审批操作，处理后将继续推进。
          </div>
        )}
        {subagent.status === "interrupted" && (
          <div className="flex items-center gap-2 border-b border-line bg-well px-3 py-2 text-meta text-fg-2">
            <PauseCircle className="h-3.5 w-3.5 shrink-0 text-warn" />
            上次运行因桌面重启中断，可在下方输入指示继续唤醒它。
          </div>
        )}
        {subagent.status === "timed_out" && (
          <div className="flex items-center gap-2 border-b border-line bg-[color-mix(in_srgb,var(--err)_8%,transparent)] px-3 py-2 text-meta text-err">
            <TimerOff className="h-3.5 w-3.5 shrink-0" />
            该子代理因长期不活动而自动超时停止，可发送新指令重新激活。
          </div>
        )}
        {subagent.lastError && (
          <div className="m-3 flex items-start gap-2 rounded-md bg-[color-mix(in_srgb,var(--err)_8%,transparent)] px-3 py-2 text-meta text-err">
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="break-words">{subagent.lastError}</span>
          </div>
        )}

        {subagent.mode === "worktree" && (
          <div className="border-b border-line p-3">
            <WorktreeControls subagent={subagent} />
          </div>
        )}

        {liveEntries.length > 0 ? (
          <div className="fs-session">
            <SubSessionTimeline
              entries={liveEntries}
              live={Boolean(workerSession?.isStreaming)}
              streamingReplyId={workerSession?.isStreaming ? workerSession.currentAssistantId : null}
              openStepId={openStepId}
              onStepClick={handleStepClick}
              onCollapse={() => setOpenStepId(null)}
            />
          </div>
        ) : loadingDetail && !outputText ? (
          <Hint icon={<Loader2 className="h-4 w-4 animate-spin text-accent" />} text="读取子代理产物与事件…" />
        ) : outputText ? (
          <div className="p-3 text-body text-fg">
            <Markdown text={outputText} />
          </div>
        ) : (
          <Hint
            icon={
              subagent.status === "running" ? (
                <Loader2 className="h-4 w-4 animate-spin text-accent" />
              ) : undefined
            }
            text={subagent.status === "running" ? "子代理正在执行，等待输出…" : "暂无输出产物"}
          />
        )}

        {detail && detail.events.length > 0 && (
          <div className="border-t border-line p-3">
            <div className="mb-2 text-meta font-semibold uppercase tracking-wide text-fg-4">
              近期轨迹 ({detail.events.length})
            </div>
            <div className="space-y-1.5">
              {detail.events.slice(-12).map((ev, idx) => (
                <div
                  key={`${ev.ts}-${idx}`}
                  className="flex items-start gap-2 rounded bg-well px-2.5 py-1.5 text-meta text-fg-3"
                >
                  <span className="shrink-0 font-mono text-fg-4">{fmtTime(ev.ts)}</span>
                  <span className="shrink-0 font-medium text-fg-2">{ev.eventType}</span>
                  <span className="min-w-0 flex-1 break-words text-fg-3">
                    {ev.error || ev.message || fmtSubagentStatus(ev.status)}
                  </span>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* 底部：人工直接向子代理发消息 / 接管控制条 */}
      {canSendMessage && (
        <div className="shrink-0 border-t border-line bg-well/60 p-2.5">
          <div className="mb-1.5 flex items-center justify-between text-meta text-fg-3">
            <span>直接向子代理发消息</span>
            {subagent.status === "running" && (
              <label className="inline-flex cursor-pointer items-center gap-1.5 text-fg-2">
                <input
                  type="checkbox"
                  checked={interruptCurrent}
                  onChange={(e) => setInterruptCurrent(e.target.checked)}
                  className="h-3 w-3 rounded border-line"
                />
                中断当前轮并重发
              </label>
            )}
          </div>
          <div className="flex items-end gap-2">
            <textarea
              rows={2}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void handleSend();
                }
              }}
              placeholder={
                subagent.status === "running"
                  ? "输入追加提示或纠偏意见 (Enter 发送)…"
                  : "输入继续指令唤醒子代理 (Enter 发送)…"
              }
              className="min-h-[48px] flex-1 resize-none rounded-md border border-line bg-card px-2.5 py-1.5 text-body text-fg placeholder:text-fg-4 focus:border-accent focus:outline-none"
            />
            <button
              type="button"
              disabled={sending || !draft.trim()}
              onClick={() => void handleSend()}
              className="inline-flex h-8 shrink-0 items-center gap-1 rounded-md bg-accent px-3 text-meta font-medium text-on-accent transition-opacity duration-fast ease-out hover:opacity-90 disabled:opacity-40"
              title="发送给该子代理"
            >
              {sending ? <Loader2 className="h-3 w-3 animate-spin" /> : <Send className="h-3 w-3" />}
              发送
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function WorkerLiveView({ call }: { call: BridgeCallRecord | null }) {
  const [openStepId, setOpenStepId] = useState<string | null>(null);
  const workerSession = useSessionStore((s) =>
    call?.workerSessionId ? s.sessions[call.workerSessionId] ?? null : null,
  );
  const handleStepClick = useCallback((entry: ChatEntry) => {
    setOpenStepId((cur) => (cur === entry.id ? null : entry.id));
  }, []);

  if (!call) {
    return <Hint text="调用记录已清除" />;
  }
  const entries = workerSession?.entries ?? [];
  if (entries.length === 0) {
    if (call.status === "running") {
      return <Hint icon={<Loader2 className="h-4 w-4 animate-spin text-accent" />} text="等待 Worker 输出…" />;
    }
    if (call.reply) {
      return (
        <div className="p-3 text-body text-fg-2">
          <div className="whitespace-pre-wrap break-words">{call.reply}</div>
        </div>
      );
    }
    return <Hint text={call.error || "暂无过程条目"} />;
  }
  return (
    <div className="fs-session">
      <SubSessionTimeline
        entries={entries}
        live={Boolean(workerSession?.isStreaming)}
        streamingReplyId={workerSession?.isStreaming ? workerSession.currentAssistantId : null}
        openStepId={openStepId}
        onStepClick={handleStepClick}
        onCollapse={() => setOpenStepId(null)}
      />
    </div>
  );
}

function SubSessionTimeline({
  entries, live = false, streamingReplyId = null, openStepId, onStepClick, onCollapse,
}: {
  entries: ChatEntry[];
  live?: boolean;
  streamingReplyId?: string | null;
  openStepId: string | null;
  onStepClick: (entry: ChatEntry) => void;
  onCollapse: () => void;
}) {
  const turns = useMemo(() => buildTimeline(entries), [entries]);
  const openEntry = useMemo(
    () => (openStepId ? entries.find((e) => e.id === openStepId && e.kind === "tool") ?? null : null),
    [entries, openStepId],
  );
  return (
    <div className="chat-col compact">
      {turns.map((turn, idx) => (
        <TurnView
          key={turn.id}
          turn={turn}
          live={live && idx === turns.length - 1}
          streamingReplyId={streamingReplyId}
          selectedId={openStepId}
          revealSeq={0}
          onStepClick={onStepClick}
        />
      ))}
      {openEntry && (
        <div className="fs-detail">
          <StepDetail key={openEntry.id} entry={openEntry} onBack={onCollapse} hideLocate />
        </div>
      )}
    </div>
  );
}

function Hint({ icon, text }: { icon?: ReactNode; text: string }) {
  return (
    <div className="flex items-center justify-center gap-2 px-4 py-10 text-label text-fg-3">
      {icon}
      {text}
    </div>
  );
}
