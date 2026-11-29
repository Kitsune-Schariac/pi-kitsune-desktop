// 跨 Agent 召唤 / 桥接调用卡片: 展示来源→目标、只读锁标、状态、耗时、真实用量/无数据、
// 实时流式片段或折叠 Markdown 回复、一键停止、点击下钻检查器「代理」页签以及采纳/忽略动作。
import { memo, useEffect, useMemo, useState } from "react";
import {
  AlertCircle,
  ArrowRight,
  Ban,
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Clock,
  Eye,
  FileText,
  Hand,
  Loader2,
  Lock,
  MessageSquarePlus,
  PauseCircle,
  Pencil,
  Send,
  ShieldAlert,
  Square,
  TimerOff,
  Wrench,
  X,
} from "lucide-react";
import { AGENT_META } from "../../lib/agent";
import {
  formatBridgeCost,
  formatBridgeDuration,
  formatBridgeTokens,
  formatSummonAdoptionPrompt,
  type BridgeCallRecord,
} from "../../lib/bridge";
import { useBridgeStore } from "../../store/bridge";
import { useSessionStore } from "../../store/session";
import { AgentBadge } from "../AgentBadge";
import { Markdown } from "../Markdown";
import { DelegatedInteractionInline } from "./DelegatedInteractionInline";
import { WorktreeControls } from "./WorktreeControls";

export const BridgeCallCard = memo(function BridgeCallCard({
  call,
  defaultExpanded,
}: {
  call: BridgeCallRecord;
  defaultExpanded?: boolean;
}) {
  const isRunning = call.status === "running";
  const [expanded, setExpanded] = useState(defaultExpanded ?? call.kind === "summon");
  const [, setTick] = useState(0);

  // 运行中每秒推进挂钟耗时，结束后自动清除定时器
  useEffect(() => {
    if (!isRunning) return;
    const t = setInterval(() => setTick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [isRunning]);

  // 实时读取隐藏 Worker 会话的最新输出文本（流式预览用）
  const livePreview = useSessionStore((s) => {
    if (!isRunning || !call.workerSessionId) return "";
    const ws = s.sessions[call.workerSessionId];
    if (!ws) return "";
    for (let i = ws.entries.length - 1; i >= 0; i--) {
      const e = ws.entries[i];
      if (e.kind === "message" && e.role === "assistant" && e.text) {
        return e.text;
      }
    }
    return "";
  });

  const liveToolCount = useSessionStore((s) => {
    if (!isRunning || !call.workerSessionId) return 0;
    const ws = s.sessions[call.workerSessionId];
    if (!ws) return 0;
    return ws.entries.filter((e) => e.kind === "tool").length;
  });

  const cancelCall = useBridgeStore((s) => s.cancelCall);
  const markAdopted = useBridgeStore((s) => s.markAdopted);
  const dismissCall = useBridgeStore((s) => s.dismissCall);
  const openWorkerInspector = useBridgeStore((s) => s.openWorkerInspector);
  const openSubagentInspector = useBridgeStore((s) => s.openSubagentInspector);
  const readSubagentDetail = useBridgeStore((s) => s.readSubagentDetail);
  const subagentsById = useBridgeStore((s) => s.subagentsById);
  const allDelegatedPerms = useBridgeStore((s) => s.delegatedPermissions);
  const allDelegatedPrompts = useBridgeStore((s) => s.delegatedPrompts);
  const [fullOutputText, setFullOutputText] = useState<string | null>(null);
  const [loadingFullOutput, setLoadingFullOutput] = useState(false);

  const matchedSubagent = useMemo(() => {
    if (!call.workerSessionId) return null;
    for (const r of Object.values(subagentsById)) {
      if (r.workerSessionId === call.workerSessionId) return r;
    }
    return null;
  }, [subagentsById, call.workerSessionId]);

  const pendingPerms = useMemo(
    () => allDelegatedPerms.filter((r) => r.origin?.callId === call.callId),
    [allDelegatedPerms, call.callId],
  );
  const pendingPrompts = useMemo(
    () => allDelegatedPrompts.filter((r) => r.origin?.callId === call.callId),
    [allDelegatedPrompts, call.callId],
  );
  const pendingInteractionCount = pendingPerms.length + pendingPrompts.length;

  // 若后台可写委派发来审批或提问而卡片当前折叠，自动展开避免漏批
  useEffect(() => {
    if (pendingInteractionCount > 0) {
      setExpanded(true);
    }
  }, [pendingInteractionCount]);

  const elapsedMs = isRunning ? Math.max(0, Date.now() - call.startedAt) : call.durationMs;
  const tokenText = useMemo(() => formatBridgeTokens(call.usage), [call.usage]);
  const costText = useMemo(() => formatBridgeCost(call.usage?.cost), [call.usage]);
  const targetLabel = AGENT_META[call.targetKind]?.label ?? call.targetKind;

  const handleAdopt = async () => {
    const owner = useSessionStore.getState().sessions[call.ownerSessionId];
    if (!owner) return;
    markAdopted(call.callId);
    const text = formatSummonAdoptionPrompt(call);
    await useSessionStore.getState().sendPrompt(call.ownerSessionId, text);
  };

  const handleContinueInNewSession = async () => {
    const owner = useSessionStore.getState().sessions[call.ownerSessionId];
    const cwd = owner?.cwd;
    if (!cwd) return;
    try {
      await useSessionStore.getState().startSession(cwd, { agentKind: call.targetKind });
    } catch {
      /* startSession 内部已提示 */
    }
  };

  const handleLoadFullOutput = async () => {
    if (!matchedSubagent || loadingFullOutput) return;
    setLoadingFullOutput(true);
    try {
      const detail = await readSubagentDetail(matchedSubagent.subagentId, 20);
      setFullOutputText(detail.fullOutput || call.reply);
    } catch (e) {
      useSessionStore.getState().notify(`读取完整输出失败: ${String(e)}`, "error");
    } finally {
      setLoadingFullOutput(false);
    }
  };

  if (call.dismissed) {
    return null;
  }

  return (
    <section
      className="my-3 overflow-hidden rounded-lg border border-edge bg-card shadow-sm"
      aria-label={`跨 Agent 调用：${targetLabel}`}
    >
      {/* 顶栏：来源 → 目标 + 只读锁标 + 状态 + 耗时 + 操作按钮 */}
      <div className="flex flex-wrap items-center gap-2 border-b border-line bg-well/50 px-3 py-2">
        <button
          type="button"
          onClick={() => setExpanded((v) => !v)}
          aria-expanded={expanded}
          className="flex min-w-0 flex-1 items-center gap-2 text-left"
        >
          {expanded ? (
            <ChevronDown className="h-[14px] w-[14px] shrink-0 text-fg-4" />
          ) : (
            <ChevronRight className="h-[14px] w-[14px] shrink-0 text-fg-4" />
          )}
          {isRunning ? (
            <span className="live-dot" />
          ) : matchedSubagent?.status === "waiting_approval" ? (
            <ShieldAlert className="h-[14px] w-[14px] shrink-0 text-warn" />
          ) : matchedSubagent?.status === "interrupted" ? (
            <PauseCircle className="h-[14px] w-[14px] shrink-0 text-warn" />
          ) : matchedSubagent?.status === "timed_out" ? (
            <TimerOff className="h-[14px] w-[14px] shrink-0 text-err" />
          ) : call.status === "ok" ? (
            <CheckCircle2 className="h-[14px] w-[14px] shrink-0 text-ok" />
          ) : call.status === "cancelled" ? (
            <Ban className="h-[14px] w-[14px] shrink-0 text-fg-4" />
          ) : (
            <AlertCircle className="h-[14px] w-[14px] shrink-0 text-err" />
          )}

          <span className="flex shrink-0 items-center gap-1">
            <AgentBadge kind={call.callerKind} size="sm" />
            <ArrowRight className="h-3 w-3 text-fg-4" />
            <AgentBadge kind={call.targetKind} size="sm" />
          </span>

          <span className="truncate text-label font-medium text-fg">
            {call.kind === "summon"
              ? `召唤 ${targetLabel}`
              : call.mode === "read_write"
                ? `委派 ${targetLabel}`
                : `咨询 ${targetLabel}`}
          </span>

          {matchedSubagent?.role && (
            <span className="shrink-0 rounded bg-well px-2 py-0.5 text-meta text-fg-3">
              {matchedSubagent.role}
            </span>
          )}

          {matchedSubagent && matchedSubagent.turnCount > 0 && (
            <span className="shrink-0 rounded bg-fg/[0.05] px-1.5 py-0.5 font-mono text-meta text-fg-3">
              第 {matchedSubagent.turnCount} 轮
            </span>
          )}

          {call.mode === "read_only" ? (
            <span
              className="inline-flex shrink-0 items-center gap-1 rounded bg-fg/[0.05] px-2 py-1 text-meta text-fg-3"
              title="只读安全边界：禁止改文件与执行写命令"
            >
              <Lock className="h-3 w-3" />
              只读
            </span>
          ) : (
            <span
              className="inline-flex shrink-0 items-center gap-1 rounded bg-[color-mix(in_srgb,var(--warn)_14%,transparent)] px-2 py-1 text-meta font-medium text-warn"
              title="可写委派 (execute)：持有当前目录工作区写租约"
            >
              <Pencil className="h-3 w-3" />
              可写
            </span>
          )}

          {pendingInteractionCount > 0 && (
            <span className="inline-flex shrink-0 items-center gap-1 rounded bg-[color-mix(in_srgb,var(--warn)_18%,transparent)] px-2 py-1 text-meta font-semibold text-warn">
              <ShieldAlert className="h-3 w-3" />
              待审批 ({pendingInteractionCount})
            </span>
          )}
        </button>

        <div className="flex shrink-0 items-center gap-2 text-meta tabular-nums text-fg-3">
          <span className="inline-flex items-center gap-1 font-mono">
            <Clock className="h-3 w-3 text-fg-4" />
            {formatBridgeDuration(elapsedMs)}
          </span>

          {matchedSubagent ? (
            <button
              type="button"
              onClick={() => openSubagentInspector(matchedSubagent.subagentId)}
              className="inline-flex h-6 items-center gap-1 rounded-md px-2 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
              title="在右侧检查器打开子代理详情与人工干预输入框"
            >
              <Hand className="h-3 w-3" />
              接管
            </button>
          ) : (
            call.workerSessionId && (
              <button
                type="button"
                onClick={() => openWorkerInspector(call.callId)}
                className="inline-flex h-6 items-center gap-1 rounded-md px-2 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
                title="在右侧检查器「代理」页签查看完整执行过程"
              >
                <Eye className="h-3 w-3" />
                过程
              </button>
            )
          )}

          {isRunning && (
            <button
              type="button"
              onClick={() => void cancelCall(call.callId)}
              className="inline-flex h-6 items-center gap-1 rounded-md bg-[color-mix(in_srgb,var(--err)_12%,transparent)] px-2 text-meta font-medium text-err transition-colors duration-fast ease-out hover:bg-[color-mix(in_srgb,var(--err)_20%,transparent)]"
              title="立即停止此次跨 Agent 调用"
            >
              <Square className="h-[10px] w-[10px] fill-current" />
              停止
            </button>
          )}
        </div>
      </div>

      {/* 主体：问题摘要 + 工具/真实用量元信息 + 正文/流式预览 */}
      {expanded && (
        <div className="space-y-3 px-4 py-3">
          {call.promptPreview && (
            <div className="rounded-md bg-well px-3 py-2 text-meta text-fg-3">
              <span className="mr-2 font-medium text-fg-4">问题</span>
              <span className="break-words">{call.promptPreview}</span>
            </div>
          )}

          {/* Stage 5：就地内嵌委派审批与提问区（不弹全局模态框抢焦点） */}
          <DelegatedInteractionInline permissions={pendingPerms} prompts={pendingPrompts} />

          {/* 运行中流式预览或最终 Markdown 回复 */}
          {isRunning ? (
            <div className="text-body text-fg-2">
              {livePreview ? (
                <div className="max-h-60 overflow-y-auto pr-1">
                  <Markdown text={livePreview} />
                </div>
              ) : (
                <div className="flex items-center gap-2 py-1 text-label text-fg-3">
                  <span>
                    {call.mode === "read_write"
                      ? `${targetLabel} 正在执行可写委派`
                      : `${targetLabel} 正在只读分析中`}
                  </span>
                  {liveToolCount > 0 && (
                    <span className="font-mono text-meta text-fg-4">
                      · 已调用 {liveToolCount} 次{call.mode === "read_write" ? "工具" : "只读工具"}
                    </span>
                  )}
                </div>
              )}
            </div>
          ) : call.reply || fullOutputText ? (
            <div className="space-y-2">
              <div className="max-h-96 overflow-y-auto pr-1 text-body text-fg">
                <Markdown text={fullOutputText ?? call.reply} />
              </div>
              {call.truncated && matchedSubagent && fullOutputText === null && (
                <button
                  type="button"
                  disabled={loadingFullOutput}
                  onClick={() => void handleLoadFullOutput()}
                  className="inline-flex h-6 items-center gap-1.5 rounded-md border border-line bg-well px-2.5 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg disabled:opacity-50"
                >
                  {loadingFullOutput ? (
                    <Loader2 className="h-3 w-3 animate-spin" />
                  ) : (
                    <FileText className="h-3 w-3" />
                  )}
                  展开完整磁盘产物
                </button>
              )}
            </div>
          ) : null}

          {call.error && (
            <div className="flex items-start gap-2 rounded-md bg-[color-mix(in_srgb,var(--err)_8%,transparent)] px-3 py-2 text-label text-err">
              <AlertCircle className="mt-1 h-[14px] w-[14px] shrink-0" />
              <span className="break-words">{call.error}</span>
            </div>
          )}

          {matchedSubagent && matchedSubagent.mode === "worktree" && (
            <WorktreeControls subagent={matchedSubagent} compact />
          )}

          {/* 工具统计 + 真实用量（缺省诚实显示无数据） */}
          {!isRunning && (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-line pt-2 text-meta tabular-nums text-fg-4">
              {call.toolSummary.length > 0 && (
                <span className="inline-flex flex-wrap items-center gap-2">
                  <Wrench className="h-3 w-3 shrink-0" />
                  {call.toolSummary.slice(0, 5).map((t) => (
                    <span key={t.name} className="rounded bg-well px-2 py-1 font-mono text-fg-3">
                      {t.name}×{t.count}
                    </span>
                  ))}
                </span>
              )}
              <span className="ml-auto font-mono">
                {tokenText ? (
                  <>
                    用量 {tokenText}
                    {costText ? ` · ${costText}` : ""}
                  </>
                ) : (
                  "用量 无数据"
                )}
              </span>
            </div>
          )}

          {/* 桥接调用支持一键「在新会话继续对话」 */}
          {call.kind === "bridge" && !isRunning && (
            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                type="button"
                onClick={() => void handleContinueInNewSession()}
                className="inline-flex h-7 items-center gap-2 rounded-md border border-line bg-well px-3 text-label text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
                title={`以 ${targetLabel} 在当前项目目录开启新会话继续讨论`}
              >
                <MessageSquarePlus className="h-[14px] w-[14px]" />
                用 {targetLabel} 开新会话继续
              </button>
            </div>
          )}

          {/* 场景 2a 显式召唤闭环操作：发给主 Agent / 忽略 */}
          {call.kind === "summon" && !isRunning && (
            <div className="flex items-center justify-end gap-2 pt-1">
              {call.adopted ? (
                <span className="inline-flex items-center gap-1 text-meta text-ok">
                  <Check className="h-[14px] w-[14px]" />
                  已发给主 Agent
                </span>
              ) : (
                <>
                  <button
                    type="button"
                    onClick={() => dismissCall(call.callId)}
                    className="inline-flex h-7 items-center gap-1 rounded-md px-3 text-label text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
                  >
                    <X className="h-[14px] w-[14px]" />
                    忽略
                  </button>
                  {call.reply.trim().length > 0 && (
                    <button
                      type="button"
                      onClick={() => void handleAdopt()}
                      className="inline-flex h-7 items-center gap-2 rounded-md bg-accent px-3 text-label font-medium text-on-accent transition-opacity duration-fast ease-out hover:opacity-90"
                    >
                      <Send className="h-3 w-3" />
                      将结论发给主 Agent
                    </button>
                  )}
                </>
              )}
            </div>
          )}
        </div>
      )}
    </section>
  );
});
