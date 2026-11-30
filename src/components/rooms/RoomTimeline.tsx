// 群聊时间线 (RoomTimeline): 渲染持久化转录记录 + 按成员芯片顺序预留实时流式气泡（防跳动交错）+
// 复用 StepGroup 下钻检查器 + 建议接力芯片 (RelaySuggestionBar)。
import { memo, useEffect, useMemo, useRef } from "react";
import {
  AlertCircle,
  ArrowRight,
  Clock,
  Info,
  Lock,
  Pencil,
  ShieldAlert,
  Wrench,
  X,
} from "lucide-react";
import { formatBridgeCost, formatBridgeDuration, formatBridgeTokens } from "../../lib/bridge";
import type { MemberTurnLiveState, RelaySuggestion, RoomMeta, TranscriptRecord } from "../../lib/room";
import { useBridgeStore } from "../../store/bridge";
import { EMPTY_ROOM_LIVE, EMPTY_ROOM_RECORDS, useRoomsStore } from "../../store/rooms";
import { useSessionStore, type ChatEntry } from "../../store/session";
import { AgentBadge } from "../AgentBadge";
import { DelegatedInteractionInline } from "../bridge/DelegatedInteractionInline";
import { Markdown } from "../Markdown";
import { StepGroup } from "../timeline/StepGroup";
import { Button, CopyButton } from "../ui";

export function RoomTimeline({ meta, inputBarH = 0 }: { meta: RoomMeta; inputBarH?: number }) {
  const records = useRoomsStore((s) => s.recordsById[meta.roomId] ?? EMPTY_ROOM_RECORDS);
  const liveMap = useRoomsStore((s) => s.liveByRoom[meta.roomId] ?? EMPTY_ROOM_LIVE);
  const relay = useRoomsStore((s) => s.relayByRoom[meta.roomId] ?? null);
  const confirmRelay = useRoomsStore((s) => s.confirmRelay);
  const dismissRelay = useRoomsStore((s) => s.dismissRelay);

  const visibleRecords = useMemo(
    () => records.filter((r) => r.type !== "member_delivery"),
    [records],
  );

  // 按房间成员芯片顺序排列运行中成员，预留稳定气泡位避免并发流式上下跳动
  const orderedLive = useMemo<MemberTurnLiveState[]>(() => {
    const out: MemberTurnLiveState[] = [];
    for (const m of meta.members) {
      const st = liveMap[m.memberId];
      if (st && st.state === "running") out.push(st);
    }
    return out;
  }, [meta.members, liveMap]);

  const containerRef = useRef<HTMLDivElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const autoScrollRef = useRef(true);

  const handleScroll = () => {
    const el = containerRef.current;
    if (!el) return;
    autoScrollRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 90;
  };

  useEffect(() => {
    if (!autoScrollRef.current) return;
    endRef.current?.scrollIntoView({ behavior: "auto" });
  }, [visibleRecords.length, orderedLive.length, relay]);

  return (
    <div className="relative min-h-0 flex-1">
      <div
        ref={containerRef}
        onScroll={handleScroll}
        className="chat-scroll h-full overflow-y-auto overflow-x-hidden"
        style={{ paddingBottom: inputBarH + 40 }}
      >
        {visibleRecords.length === 0 && orderedLive.length === 0 ? (
          <div className="py-20 text-center text-body text-fg-4">
            在下方输入消息开始群聊（输入 @ 可点名成员或 @all 并行评审）
          </div>
        ) : (
          <div className="chat-col space-y-6">
            {visibleRecords.map((rec) => (
              <TranscriptRow key={rec.seq} record={rec} />
            ))}

            {/* 预留顺序并行实时气泡 */}
            {orderedLive.length > 0 && (
              <div className="space-y-4" aria-label="成员实时响应区">
                {orderedLive.map((live) => (
                  <LiveMemberBubble key={live.memberId} roomId={meta.roomId} live={live} />
                ))}
              </div>
            )}

            {/* 默认建议式接力芯片 */}
            {relay && (
              <RelaySuggestionBar
                suggestion={relay}
                onConfirm={() => void confirmRelay(meta.roomId)}
                onDismiss={() => dismissRelay(meta.roomId)}
              />
            )}

            <div ref={endRef} />
          </div>
        )}
      </div>
    </div>
  );
}

const TranscriptRow = memo(function TranscriptRow({ record }: { record: TranscriptRecord }) {
  if (record.type === "user_message") {
    return (
      <div className="msg-user">
        <p className="bubble">{record.text}</p>
        <div className="msg-actions">
          <CopyButton text={record.text} title="复制提问" className="chat-copy" />
        </div>
      </div>
    );
  }

  if (record.type === "system_notice") {
    return (
      <div className="notice info">
        <Info className="h-[14px] w-[14px]" />
        <span>{record.text}</span>
      </div>
    );
  }

  if (record.type !== "agent_message") return null;

  const tokenText = formatBridgeTokens(record.usage);
  const costText = formatBridgeCost(record.usage?.cost);

  return (
    <article className="overflow-hidden rounded-lg border border-edge bg-card shadow-sm">
      <div className="flex flex-wrap items-center gap-2 border-b border-line bg-well/50 px-4 py-2">
        <AgentBadge kind={record.agentKind} size="sm" />
        <span className="text-label font-semibold text-fg">{record.alias}</span>
        {record.readOnly && (
          <span
            className="inline-flex items-center gap-1 rounded bg-fg/[0.05] px-2 py-1 text-meta text-fg-3"
            title="多成员并行轮次已强制启用只读保护"
          >
            <Lock className="h-3 w-3" />
            只读
          </span>
        )}
        {record.hop > 0 && (
          <span className="rounded bg-well px-2 py-1 text-meta text-fg-4">
            接力 #{record.hop}
          </span>
        )}
        <span className="ml-auto flex items-center gap-3 font-mono text-meta tabular-nums text-fg-4">
          <span className="inline-flex items-center gap-1">
            <Clock className="h-3 w-3" />
            {formatBridgeDuration(record.durationMs)}
          </span>
          <span>
            {tokenText ? `${tokenText}${costText ? ` · ${costText}` : ""}` : "无数据"}
          </span>
        </span>
      </div>

      <div className="space-y-3 px-4 py-3">
        {record.text ? (
          <div className="ai-reply">
            <Markdown text={record.text} />
          </div>
        ) : null}

        {record.error && (
          <div className="flex items-start gap-2 rounded-md bg-[color-mix(in_srgb,var(--err)_8%,transparent)] px-3 py-2 text-label text-err">
            <AlertCircle className="mt-1 h-[14px] w-[14px] shrink-0" />
            <span className="break-words">{record.error}</span>
          </div>
        )}

        <div className="flex flex-wrap items-center gap-2 border-t border-line pt-2 text-meta text-fg-4">
          {record.toolSummary.length > 0 && (
            <span className="inline-flex flex-wrap items-center gap-2">
              <Wrench className="h-3 w-3" />
              {record.toolSummary.slice(0, 6).map((t) => (
                <span key={t.name} className="rounded bg-well px-2 py-1 font-mono text-fg-3">
                  {t.name}×{t.count}
                </span>
              ))}
            </span>
          )}
          {record.text && (
            <div className="ml-auto">
              <CopyButton text={record.text} title="复制回复" />
            </div>
          )}
        </div>
      </div>
    </article>
  );
});

const LiveMemberBubble = memo(function LiveMemberBubble({
  roomId,
  live,
}: {
  roomId: string;
  live: MemberTurnLiveState;
}) {
  const worker = useSessionStore((s) => s.sessions[live.workerSessionId] ?? null);
  const allDelegatedPerms = useBridgeStore((s) => s.delegatedPermissions);
  const allDelegatedPrompts = useBridgeStore((s) => s.delegatedPrompts);
  const entries: ChatEntry[] = worker?.entries ?? [];

  const pendingPerms = useMemo(
    () =>
      allDelegatedPerms.filter(
        (r) => r.origin?.roomId === roomId && r.origin?.memberId === live.memberId,
      ),
    [allDelegatedPerms, roomId, live.memberId],
  );
  const pendingPrompts = useMemo(
    () =>
      allDelegatedPrompts.filter(
        (r) => r.origin?.roomId === roomId && r.origin?.memberId === live.memberId,
      ),
    [allDelegatedPrompts, roomId, live.memberId],
  );
  const pendingCount = pendingPerms.length + pendingPrompts.length;

  // 只取最近一条流式回复与当前轮工具步
  const latestText = useMemo(() => {
    for (let i = entries.length - 1; i >= 0; i--) {
      const e = entries[i];
      if (e.kind === "message" && e.role === "assistant" && e.text) return e.text;
    }
    return "";
  }, [entries]);

  const recentTools = useMemo(
    () => entries.filter((e) => e.kind === "tool").slice(-8),
    [entries],
  );

  return (
    <article className="overflow-hidden rounded-lg border border-line-2 bg-card shadow-sm">
      <div className="flex flex-wrap items-center gap-2 border-b border-line bg-accent-soft px-4 py-2">
        <span className="live-dot" />
        <AgentBadge kind={live.agentKind} size="sm" />
        <span className="text-label font-semibold text-fg">{live.alias}</span>
        {live.readOnly ? (
          <span className="inline-flex items-center gap-1 rounded bg-fg/[0.06] px-2 py-1 text-meta text-fg-3">
            <Lock className="h-3 w-3" />
            并行只读
          </span>
        ) : (
          <span className="inline-flex items-center gap-1 rounded bg-[color-mix(in_srgb,var(--warn)_14%,transparent)] px-2 py-1 text-meta font-medium text-warn">
            <Pencil className="h-3 w-3" />
            单点可写
          </span>
        )}
        {pendingCount > 0 && (
          <span className="inline-flex items-center gap-1 rounded bg-[color-mix(in_srgb,var(--warn)_18%,transparent)] px-2 py-1 text-meta font-semibold text-warn">
            <ShieldAlert className="h-3 w-3" />
            待审批 ({pendingCount})
          </span>
        )}
        <span className="ml-auto text-meta text-fg-3">思考与响应中…</span>
      </div>

      <div className="space-y-3 px-4 py-3">
        <DelegatedInteractionInline permissions={pendingPerms} prompts={pendingPrompts} />
        {recentTools.length > 0 && (
          <StepGroup entries={recentTools} selectedId={null} revealSeq={0} />
        )}
        {latestText ? (
          <div className="ai-reply streaming">
            <Markdown text={latestText} />
          </div>
        ) : (
          <div className="text-body text-fg-3">等待 {live.alias} 首字响应…</div>
        )}
      </div>
    </article>
  );
});

function RelaySuggestionBar({
  suggestion,
  onConfirm,
  onDismiss,
}: {
  suggestion: RelaySuggestion;
  onConfirm: () => void;
  onDismiss: () => void;
}) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-line-2 bg-card px-4 py-3 shadow-sm view-in-soft">
      <div className="flex min-w-0 items-center gap-2 text-body text-fg-2">
        <ArrowRight className="h-4 w-4 shrink-0 text-accent" />
        <span className="truncate">
          <b>{suggestion.fromAlias}</b> 建议接力给{" "}
          <b>{suggestion.targetAliases.map((a) => `@${a}`).join("、")}</b>
          <span className="ml-2 text-meta text-fg-4">(第 {suggestion.hop} 跳)</span>
        </span>
      </div>
      <div className="flex shrink-0 items-center gap-2">
        <Button size="sm" onClick={onDismiss}>
          <X className="h-3 w-3" />
          忽略
        </Button>
        <Button size="sm" variant="primary" onClick={onConfirm}>
          继续接力
        </Button>
      </div>
    </div>
  );
}
