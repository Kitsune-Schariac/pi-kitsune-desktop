// 群聊输入栏 (RoomInputBar): 共享 .composer-wrap/.composer-dock/.composer 样式体系，
// 支持 @ 浮层置顶 @all 与群成员、结构化 mentions chips、默认路由常驻提示与一键全部停止。
import { useEffect, useMemo, useRef, useState } from "react";
import { Lock, Send, Square, Users, X } from "lucide-react";
import { describeDefaultRoomRoute, type RoomMeta } from "../../lib/room";
import { EMPTY_ROOM_LIVE, useRoomsStore } from "../../store/rooms";
import { AgentBadge } from "../AgentBadge";

interface MentionTarget {
  id: string; // "all" or memberId
  label: string;
  sub: string;
  agentKind?: "pi" | "claude" | "agy" | "codex";
}

export function RoomInputBar({
  meta,
  onHeightChange,
}: {
  meta: RoomMeta;
  onHeightChange?: (h: number) => void;
}) {
  const [text, setText] = useState("");
  const [mentions, setMentions] = useState<string[]>([]);
  const [mentionQuery, setMentionQuery] = useState<string | null>(null);
  const [activeIdx, setActiveIdx] = useState(0);
  const triggerPosRef = useRef(-1);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const dockRef = useRef<HTMLDivElement>(null);

  const sendMessage = useRoomsStore((s) => s.sendMessage);
  const stopAll = useRoomsStore((s) => s.stopAll);
  const liveMap = useRoomsStore((s) => s.liveByRoom[meta.roomId] ?? EMPTY_ROOM_LIVE);
  const runningCount = Object.values(liveMap).filter((x) => x.state === "running").length;

  useEffect(() => {
    const el = dockRef.current;
    if (!el) return;
    onHeightChange?.(el.offsetHeight);
    const ro = new ResizeObserver(() => onHeightChange?.(el.offsetHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, [onHeightChange]);

  useEffect(() => {
    setMentions([]);
    setMentionQuery(null);
  }, [meta.roomId]);

  const unmutedMembers = useMemo(
    () => meta.members.filter((m) => !m.muted),
    [meta.members],
  );

  const mentionCandidates = useMemo<MentionTarget[]>(() => {
    const list: MentionTarget[] = [
      {
        id: "all",
        label: "all（全员并行）",
        sub: `同时点名全部 ${unmutedMembers.length} 名非静音成员 · 强制只读`,
      },
      ...unmutedMembers.map((m) => ({
        id: m.memberId,
        label: m.alias,
        sub: m.persona || `${m.agentKind.toUpperCase()} 群成员`,
        agentKind: m.agentKind,
      })),
    ];
    if (!mentionQuery) return list;
    const q = mentionQuery.trim().toLowerCase();
    return list.filter(
      (c) => c.label.toLowerCase().includes(q) || c.sub.toLowerCase().includes(q),
    );
  }, [unmutedMembers, mentionQuery]);

  const pickMention = (item: MentionTarget) => {
    const tr = triggerPosRef.current;
    if (tr >= 0) {
      let end = tr + 1;
      while (end < text.length && !/\s/.test(text[end])) end++;
      setText(text.slice(0, tr) + text.slice(end));
      requestAnimationFrame(() => {
        const el = textareaRef.current;
        if (el) {
          el.focus({ preventScroll: true });
          el.setSelectionRange(tr, tr);
        }
      });
    }
    setMentions((prev) => {
      if (item.id === "all") return ["all"];
      const filtered = prev.filter((x) => x !== "all");
      return filtered.includes(item.id) ? filtered : [...filtered, item.id];
    });
    setMentionQuery(null);
    triggerPosRef.current = -1;
  };

  const handleChange = (e: React.ChangeEvent<HTMLTextAreaElement>) => {
    const t = e.target.value;
    const sel = e.target.selectionStart ?? t.length;
    setText(t);

    if (mentionQuery !== null) {
      const tr = triggerPosRef.current;
      if (tr < 0 || tr >= t.length || t[tr] !== "@" || sel <= tr) {
        setMentionQuery(null);
        triggerPosRef.current = -1;
        return;
      }
      const q = t.slice(tr + 1, sel);
      if (/\s/.test(q)) {
        setMentionQuery(null);
        triggerPosRef.current = -1;
        return;
      }
      setMentionQuery(q);
      setActiveIdx(0);
      return;
    }

    if (sel >= 1 && t[sel - 1] === "@") {
      // 允许行首、空白或中文字符后触发 @，过滤 ASCII 邮箱
      const prev = sel >= 2 ? t[sel - 2] : "";
      const isEmail = /[A-Za-z0-9._-]/.test(prev);
      if (!isEmail) {
        triggerPosRef.current = sel - 1;
        setMentionQuery("");
        setActiveIdx(0);
      }
    }
  };

  const handleSend = async () => {
    const trimmed = text.trim();
    if (!trimmed) return;
    const sendMentions = [...mentions];
    setText("");
    setMentions([]);
    setMentionQuery(null);
    triggerPosRef.current = -1;
    await sendMessage(meta.roomId, trimmed, sendMentions);
    textareaRef.current?.focus({ preventScroll: true });
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (mentionQuery !== null && mentionCandidates.length > 0) {
      if (e.key === "ArrowDown" && !e.nativeEvent.isComposing) {
        e.preventDefault();
        setActiveIdx((i) => (i + 1) % mentionCandidates.length);
        return;
      }
      if (e.key === "ArrowUp" && !e.nativeEvent.isComposing) {
        e.preventDefault();
        setActiveIdx((i) => (i - 1 + mentionCandidates.length) % mentionCandidates.length);
        return;
      }
      if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
        e.preventDefault();
        const c = mentionCandidates[Math.min(activeIdx, mentionCandidates.length - 1)];
        if (c) pickMention(c);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setMentionQuery(null);
        triggerPosRef.current = -1;
        return;
      }
    }
    if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      void handleSend();
    }
  };

  const routeHint = useMemo(() => {
    if (mentions.includes("all")) {
      return `本条将并行发给全员 (${unmutedMembers.length} 人 · 强制只读)`;
    }
    if (mentions.length > 0) {
      const names = mentions
        .map((id) => meta.members.find((m) => m.memberId === id)?.alias)
        .filter(Boolean);
      return `本条发给：${names.map((n) => `@${n}`).join("、")}${names.length > 1 ? "（并行只读）" : ""}`;
    }
    return `下一条默认发给：${describeDefaultRoomRoute(meta)}`;
  }, [mentions, meta, unmutedMembers.length]);

  return (
    <div className="composer-wrap">
      <div ref={dockRef} className="composer-dock">
        <div className="composer">
          <div className="relative px-5 pt-3">
            {/* @ 成员与 @all 浮层 */}
            {mentionQuery !== null && (
              <div className="popover absolute bottom-full left-0 z-50 mb-2 w-80 p-1 view-in-soft">
                <div className="flex items-center justify-between px-2 py-1 text-meta text-fg-4">
                  <span>选择群成员或 @all · Enter 确认</span>
                  <button
                    type="button"
                    onClick={() => setMentionQuery(null)}
                    className="rounded p-1 hover:bg-hover"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </div>
                <div className="max-h-56 overflow-y-auto">
                  {mentionCandidates.map((c, idx) => (
                    <button
                      key={c.id}
                      type="button"
                      onClick={() => pickMention(c)}
                      onMouseEnter={() => setActiveIdx(idx)}
                      className={`flex w-full items-center gap-2 rounded-md px-2 py-2 text-left text-meta transition-colors duration-fast ease-out ${
                        idx === activeIdx ? "bg-accent-soft text-fg" : "text-fg-2 hover:bg-hover"
                      }`}
                    >
                      {c.agentKind ? (
                        <AgentBadge kind={c.agentKind} size="sm" />
                      ) : (
                        <Users className="h-4 w-4 shrink-0 text-accent" />
                      )}
                      <span className="min-w-0 flex-1">
                        <span className="block truncate font-medium">@{c.label}</span>
                        <span className="block truncate text-fg-4">{c.sub}</span>
                      </span>
                      {c.id === "all" && <Lock className="h-3 w-3 shrink-0 text-fg-4" />}
                    </button>
                  ))}
                  {mentionCandidates.length === 0 && (
                    <div className="px-3 py-3 text-center text-meta text-fg-4">无匹配成员</div>
                  )}
                </div>
              </div>
            )}

            {/* 已选结构化 mention chips */}
            {mentions.length > 0 && (
              <div className="mb-2 flex flex-wrap gap-2">
                {mentions.map((id) => {
                  const m = meta.members.find((x) => x.memberId === id);
                  return (
                    <span
                      key={id}
                      className="flex h-7 items-center gap-2 rounded-full border border-line-2 bg-accent-soft pl-2 pr-1 text-label text-fg"
                    >
                      {m ? (
                        <>
                          <AgentBadge kind={m.agentKind} size="sm" />
                          <span>@{m.alias}</span>
                        </>
                      ) : (
                        <>
                          <Users className="h-3 w-3 text-accent" />
                          <span>@all 并行只读</span>
                        </>
                      )}
                      <button
                        type="button"
                        onClick={() => setMentions((prev) => prev.filter((x) => x !== id))}
                        className="grid h-5 w-5 place-items-center rounded-full text-fg-4 hover:bg-hover hover:text-fg"
                      >
                        <X className="h-3 w-3" />
                      </button>
                    </span>
                  );
                })}
              </div>
            )}
          </div>

          <textarea
            ref={textareaRef}
            value={text}
            onChange={handleChange}
            onKeyDown={handleKeyDown}
            rows={2}
            placeholder="输入群聊消息"
            className="max-h-[256px] w-full resize-none overflow-y-auto bg-transparent px-5 pb-1 pt-3 text-lead leading-relaxed text-fg outline-none placeholder:text-fg-4"
          />

          <div className="flex items-center justify-between gap-2 px-4 pb-2 pt-1">
            <span className="truncate text-meta text-fg-3">{routeHint}</span>
            <div className="flex shrink-0 items-center gap-2">
              {runningCount > 0 && (
                <button
                  type="button"
                  onClick={() => void stopAll(meta.roomId)}
                  className="composer-send"
                  data-stop="true"
                  title="全部停止"
                  aria-label="全部停止"
                >
                  <Square className="h-3 w-3 fill-current" />
                </button>
              )}
              {/* 与单聊同一套三态: 没内容灰 / 有内容强调色; 运行中的中止是旁边单独的深色键 (群聊运行中也能继续发) */}
              <button
                type="button"
                onClick={() => void handleSend()}
                disabled={!text.trim()}
                data-ready={Boolean(text.trim())}
                className="composer-send"
                title="发送（Enter）；@ 点名成员，@all 并行只读评审"
                aria-label="发送"
              >
                <Send className="h-4 w-4" />
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
