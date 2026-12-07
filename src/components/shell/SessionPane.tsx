import { useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Database, Loader2, Plus, Search, Trash2, Users } from "lucide-react";
import { ProjectList } from "../ProjectList";
import { AgentPickerMenu } from "../AgentPickerMenu";
import { AgentBadge } from "../AgentBadge";
import { RoomCreateModal } from "../rooms/RoomCreateModal";
import { useResizableWidth } from "../../hooks/useResizableWidth";
import { useSessionStore } from "../../store/session";
import { useRoomsStore } from "../../store/rooms";
import { useUiStore, type AgentFilter, type SessionListMode } from "../../store/ui";
import type { AgentKind } from "../../lib/agent";
import { Segmented } from "../ui";

const LIST_MODES: { value: SessionListMode; label: string }[] = [
  { value: "recent", label: "最近" },
  { value: "projects", label: "项目" },
];

const AGENT_FILTERS: { value: AgentFilter; label: string }[] = [
  { value: "all", label: "全部" },
  { value: "rooms", label: "群聊" },
  { value: "pi", label: "PI" },
  { value: "claude", label: "CC" },
  { value: "agy", label: "AGY" },
  { value: "codex", label: "CDX" },
];

/**
 * 会话列表 (第二列): 列头 (搜索 + 新建) + 「最近 / 项目」分段 + Agent 过滤胶囊 + 列表体。
 * 收起与拖拽调宽由 paneOpen / 右缘手柄控制。
 */
export function SessionPane() {
  const paneOpen = useUiStore((s) => s.paneOpen);
  const listMode = useUiStore((s) => s.listMode);
  const setListMode = useUiStore((s) => s.setListMode);
  const agentFilter = useUiStore((s) => s.agentFilter);
  const setAgentFilter = useUiStore((s) => s.setAgentFilter);
  const startSession = useSessionStore((s) => s.startSession);
  const activeSessionCwd = useSessionStore((s) =>
    s.activeSessionId ? s.sessions[s.activeSessionId]?.cwd ?? "" : "",
  );
  const rooms = useRoomsStore((s) => s.rooms);
  const activeRoomId = useRoomsStore((s) => s.activeRoomId);
  const liveByRoom = useRoomsStore((s) => s.liveByRoom);
  const openRoom = useRoomsStore((s) => s.openRoom);
  const closeActiveRoom = useRoomsStore((s) => s.closeActiveRoom);
  const deleteRoom = useRoomsStore((s) => s.deleteRoom);
  const { width, dragging, onDragStart } = useResizableWidth({
    storageKey: "kitsune.sidebarWidth",
    defaultValue: 264,
    min: 200,
    max: 480,
  });
  const [adding, setAdding] = useState(false);
  const [pickerPos, setPickerPos] = useState<{ x: number; y: number } | null>(null);
  const [roomModalOpen, setRoomModalOpen] = useState(false);
  const [query, setQuery] = useState("");
  const searchRef = useRef<HTMLInputElement>(null);

  // 全局 "/" 聚焦搜索: 输入框/弹窗/覆盖层打开时让位, 不抢焦点
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      const tag = el?.tagName;
      const typing = tag === "INPUT" || tag === "TEXTAREA" || el?.isContentEditable;
      const covered = !!document.querySelector("[data-overlay]");
      if (e.key !== "/" || typing || covered || e.metaKey || e.ctrlKey || e.altKey) return;
      e.preventDefault();
      searchRef.current?.focus();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // 选中 Agent → 选目录 → 启动会话
  const handleAddProjectWithAgent = async (agentKind: AgentKind) => {
    if (adding) return;
    try {
      const dir = await open({ directory: true, multiple: false, title: "选择项目目录" });
      if (typeof dir !== "string") return;
      setAdding(true);
      closeActiveRoom();
      await startSession(dir, { agentKind });
    } catch (e) {
      console.error("添加项目失败", e);
    }
    setAdding(false);
  };

  return (
    <aside
      data-pane={paneOpen ? "open" : "closed"}
      style={{ width: paneOpen ? width : 0 }}
      className="shell-sessions relative shrink-0 overflow-hidden"
    >
      {/* 内层锁死展开宽度: 收起动画压缩外框时内容不跟着变形 (只被裁切) */}
      <div className="flex h-full flex-col" style={{ width }}>
        {/* 列头: 与主区 / 检查器同高 (--bar-h), 底线横向贯通 */}
        {/* 顶行与主区顶行同为 48px, 空白处可拖动窗口 (搜索框、按钮自动排除) */}
        <div className="bar gap-2 px-3" data-tauri-drag-region="deep">
          <label className="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-md border border-edge bg-card pl-3 pr-2 text-fg-4 shadow-sm transition duration-fast ease-out focus-within:border-line-2 focus-within:shadow-[var(--shadow-sm),0_0_0_3px_var(--accent-soft)]">
            <Search className="h-[14px] w-[14px] shrink-0" />
            <input
              ref={searchRef}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  setQuery("");
                  (e.target as HTMLInputElement).blur();
                }
              }}
              placeholder="搜索会话或项目"
              aria-label="搜索会话"
              className="min-w-0 flex-1 bg-transparent text-body text-fg outline-none placeholder:text-fg-4"
            />
            <kbd className="grid h-5 min-w-5 shrink-0 place-items-center rounded-[6px] bg-fg/[0.06] px-1 font-mono text-meta text-fg-4">
              /
            </kbd>
          </label>
          <button
            onClick={(e) => {
              e.stopPropagation();
              if (adding) return;
              const rect = e.currentTarget.getBoundingClientRect();
              setPickerPos(pickerPos ? null : { x: rect.left, y: rect.bottom + 6 });
            }}
            disabled={adding}
            className="grid h-8 w-8 shrink-0 place-items-center rounded-md border border-edge bg-card text-fg-3 shadow-sm transition duration-fast ease-out hover:border-line hover:text-fg disabled:opacity-40"
            title="新建会话 (选择 Agent 与目录)"
            aria-label="新建会话"
            aria-expanded={!!pickerPos}
          >
            {adding ? <Loader2 className="h-4 w-4 animate-spin" /> : <Plus className="h-4 w-4" />}
          </button>
        </div>

        {/* 最近 / 项目 分段 + 紧凑 Agent 过滤胶囊 */}
        <div className="space-y-2 px-3 pb-1 pt-3">
          <Segmented
            fill
            size="sm"
            value={listMode}
            options={LIST_MODES}
            onChange={setListMode}
            ariaLabel="会话列表视图"
          />
          <div className="flex items-center gap-1" role="group" aria-label="按 Agent 筛选">
            {AGENT_FILTERS.map((f) => {
              const active = agentFilter === f.value;
              return (
                <button
                  key={f.value}
                  type="button"
                  onClick={() => setAgentFilter(f.value)}
                  aria-pressed={active}
                  className={`h-6 flex-1 rounded-md text-meta transition duration-fast ease-out ${
                    active
                      ? "bg-card font-medium text-fg shadow-[var(--shadow-sm),inset_0_0_0_1px_var(--edge)]"
                      : "text-fg-4 hover:bg-hover hover:text-fg-2"
                  }`}
                >
                  {f.label}
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {/* 多 Agent 群聊区块：全部/群聊筛选下展示，与单聊清晰区分 */}
          {(agentFilter === "all" || agentFilter === "rooms") && (() => {
            const q = query.trim().toLowerCase();
            const filteredRooms = rooms.filter(
              (r) =>
                !q ||
                r.title.toLowerCase().includes(q) ||
                r.cwd.toLowerCase().includes(q) ||
                r.members.some((m) => m.alias.toLowerCase().includes(q)),
            );
            if (filteredRooms.length === 0 && agentFilter !== "rooms") return null;
            return (
              <div
                className={`px-2 pt-2 ${
                  agentFilter === "rooms" ? "flex-1 overflow-y-auto" : "max-h-48 shrink-0 overflow-y-auto pb-2"
                }`}
              >
                <div className="flex items-center justify-between px-2 pb-1 text-meta text-fg-4">
                  <span className="inline-flex items-center gap-1">
                    <Users className="h-3 w-3" />
                    多 Agent 群聊 ({filteredRooms.length})
                  </span>
                  <button
                    type="button"
                    onClick={() => setRoomModalOpen(true)}
                    className="rounded px-1 text-meta text-fg-3 hover:bg-hover hover:text-fg"
                    title="新建多 Agent 群聊"
                  >
                    + 新建
                  </button>
                </div>
                {filteredRooms.length === 0 ? (
                  <div className="px-2 py-4 text-center text-meta text-fg-4">
                    还没有群聊，点右上角 + 新建
                  </div>
                ) : (
                  <div className="space-y-1">
                    {filteredRooms.map((r) => {
                      const isActive = activeRoomId === r.roomId;
                      const running = Object.values(liveByRoom[r.roomId] ?? {}).some(
                        (x) => x.state === "running",
                      );
                      return (
                        <div
                          key={r.roomId}
                          onClick={() => void openRoom(r.roomId)}
                          className={`sess-row group relative flex cursor-pointer items-center gap-2 rounded-md px-2 py-2 text-body transition duration-fast ease-out ${
                            isActive ? "sel font-medium" : "text-fg-2 hover:bg-hover hover:text-fg"
                          }`}
                          title={`${r.title} · ${r.cwd}`}
                        >
                          <Users className="h-[14px] w-[14px] shrink-0 text-accent" />
                          <div className="min-w-0 flex-1 group-hover:pr-6">
                            <div className="truncate text-body">{r.title}</div>
                            <div className="mt-1 flex items-center gap-1 overflow-hidden">
                              {r.members.slice(0, 4).map((m) => (
                                <AgentBadge key={m.memberId} kind={m.agentKind} size="sm" />
                              ))}
                              {r.members.length > 4 && (
                                <span className="text-meta text-fg-4">+{r.members.length - 4}</span>
                              )}
                            </div>
                          </div>
                          {running && (
                            <span className="live-dot shrink-0 group-hover:opacity-0" />
                          )}
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              void deleteRoom(r.roomId);
                            }}
                            className="absolute right-1 top-1/2 -translate-y-1/2 rounded p-1 text-fg-4 opacity-0 transition duration-fast ease-out hover:text-err group-hover:opacity-100"
                            title="删除群聊"
                          >
                            <Trash2 className="h-3 w-3" />
                          </button>
                        </div>
                      );
                    })}
                  </div>
                )}
              </div>
            );
          })()}

          {agentFilter !== "rooms" && (
            <>
              <ProjectList searchQuery={query} mode={listMode} />
              {query.trim() !== "" && listMode === "projects" && (
                <div className="px-4 py-1 text-meta leading-relaxed text-fg-4">
                  搜索中：会话不按项目分组
                </div>
              )}
            </>
          )}
        </div>

        {/* 底部摘要: 兼容多 Agent 数据源 */}
        <div className="flex h-10 shrink-0 items-center gap-2 px-4 text-meta text-fg-4">
          <Database className="h-3 w-3 shrink-0" />
          <span className="truncate" title="本地 Agent 会话库 (Pi / Claude Code / Antigravity / Codex)">
            本地 Agent 会话
          </span>
        </div>
      </div>

      {/* 右缘宽度拖拽手柄 */}
      <div
        onMouseDown={onDragStart}
        className="group absolute inset-y-0 right-0 z-10 w-[7px] cursor-col-resize"
        title="拖动调整宽度"
      >
        <div
          className={`absolute inset-y-0 left-1/2 w-[3px] -translate-x-1/2 rounded-full transition-colors duration-fast ${
            dragging ? "bg-fg-3" : "bg-transparent group-hover:bg-line-2"
          }`}
        />
      </div>

      {pickerPos && (
        <AgentPickerMenu
          x={pickerPos.x}
          y={pickerPos.y}
          title="选择 Agent 并打开目录"
          onPick={(kind) => void handleAddProjectWithAgent(kind)}
          onCreateRoom={() => setRoomModalOpen(true)}
          onClose={() => setPickerPos(null)}
        />
      )}
      {roomModalOpen && (
        <RoomCreateModal
          defaultCwd={activeSessionCwd}
          onClose={() => setRoomModalOpen(false)}
        />
      )}
    </aside>
  );
}
