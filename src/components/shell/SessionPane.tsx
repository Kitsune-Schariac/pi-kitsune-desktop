import { useEffect, useRef, useState, type CSSProperties } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Check, Database, ListFilter, Loader2, Plus, Search, SquarePen, Trash2, Users } from "lucide-react";
import { ProjectList } from "../ProjectList";
import { AgentPickerMenu } from "../AgentPickerMenu";
import { RoomCreateModal } from "../rooms/RoomCreateModal";
import { useResizableWidth } from "../../hooks/useResizableWidth";
import { useSessionStore } from "../../store/session";
import { useRoomsStore } from "../../store/rooms";
import { useUiStore, type AgentFilter, type SessionListMode } from "../../store/ui";
import { AGENT_META, normalizeAgentKind, type AgentKind } from "../../lib/agent";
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
 * 会话列表 (第二列): 列表之前只有两层控件 —— 顶行 (搜索 + 新建) 和控件行 (最近 / 项目 + 筛选钮)。
 * 后端筛选收进筛选菜单; 群聊并入列表体与项目一起滚动。收起与拖拽调宽由 paneOpen / 右缘手柄控制。
 */
export function SessionPane({ yieldPane }: { yieldPane: boolean }) {
  const paneOpen = useUiStore((s) => s.paneOpen) && !yieldPane;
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
  const [filterOpen, setFilterOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const filterBtnRef = useRef<HTMLButtonElement>(null);
  const filterMenuRef = useRef<HTMLDivElement>(null);

  // 全局 "/" 聚焦搜索: 输入框/弹窗/覆盖层打开时让位, 不抢焦点
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const el = e.target as HTMLElement | null;
      const tag = el?.tagName;
      const typing = tag === "INPUT" || tag === "TEXTAREA" || el?.isContentEditable;
      const covered = !!document.querySelector("[data-overlay]");
      if (e.key !== "/" || typing || covered || e.metaKey || e.ctrlKey || e.altKey) return;
      e.preventDefault();
      const ui = useUiStore.getState();
      if (yieldPane) ui.setInspectorOpen(false);
      if (!ui.paneOpen) ui.togglePane();
      requestAnimationFrame(() => searchRef.current?.focus());
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [yieldPane]);

  // 筛选菜单: 打开时焦点进当前选中项; 点菜单和按钮以外的地方收起 (焦点随点击自然转走, 不拉回按钮)
  useEffect(() => {
    if (!filterOpen) return;
    filterMenuRef.current?.querySelector<HTMLElement>('[aria-checked="true"]')?.focus();
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (filterMenuRef.current?.contains(t) || filterBtnRef.current?.contains(t)) return;
      setFilterOpen(false);
    };
    window.addEventListener("mousedown", onDown);
    return () => window.removeEventListener("mousedown", onDown);
  }, [filterOpen]);

  const closeFilter = () => {
    setFilterOpen(false);
    filterBtnRef.current?.focus();
  };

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

  const q = query.trim().toLowerCase();
  const showRooms = agentFilter === "all" || agentFilter === "rooms";
  const filteredRooms = showRooms
    ? rooms.filter(
        (r) =>
          !q ||
          r.title.toLowerCase().includes(q) ||
          r.cwd.toLowerCase().includes(q) ||
          r.members.some((m) => m.alias.toLowerCase().includes(q)),
      )
    : [];
  const filterLabel = AGENT_FILTERS.find((f) => f.value === agentFilter)?.label ?? "全部";

  return (
    <aside
      inert={!paneOpen}
      data-pane={paneOpen ? "open" : "closed"}
      style={{ width: paneOpen ? width : 0 }}
      className="shell-sessions relative shrink-0 overflow-hidden"
    >
      <div className="flex h-full w-full flex-col">
        {/* 顶行与主区顶行同为 48px, 空白处可拖动窗口 (搜索框、按钮自动排除) */}
        <div className="bar gap-1 px-2" data-tauri-drag-region="deep">
          <label className="side-search">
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
            <kbd className="shrink-0 font-mono text-meta text-fg-4">/</kbd>
          </label>
          <button
            onClick={(e) => {
              e.stopPropagation();
              if (adding) return;
              const rect = e.currentTarget.getBoundingClientRect();
              setPickerPos(pickerPos ? null : { x: rect.left, y: rect.bottom + 6 });
            }}
            disabled={adding}
            className="side-ib"
            title="新建会话 (选择 Agent 与目录)"
            aria-label="新建会话"
            aria-expanded={!!pickerPos}
          >
            {adding ? <Loader2 className="h-4 w-4 animate-spin" /> : <SquarePen className="h-4 w-4" />}
          </button>
        </div>

        {/* 控件行: 最近 / 项目 + 筛选钮; 菜单相对这一行定位, 右上角对齐筛选钮右下角 */}
        <div className="relative flex items-center gap-1 px-2 pb-2 pt-1">
          <Segmented
            fill
            size="sm"
            value={listMode}
            options={LIST_MODES}
            onChange={setListMode}
            ariaLabel="会话列表视图"
            className="flex-1"
          />
          <button
            ref={filterBtnRef}
            type="button"
            onClick={() => setFilterOpen((v) => !v)}
            className="side-ib"
            aria-haspopup="menu"
            aria-expanded={filterOpen}
            aria-controls="agent-filter-menu"
            aria-label={agentFilter === "all" ? "按 Agent 筛选" : `按 Agent 筛选（当前：${filterLabel}）`}
            title={agentFilter === "all" ? "按 Agent 筛选" : `按 Agent 筛选（当前：${filterLabel}）`}
          >
            <ListFilter className="h-4 w-4" />
            {agentFilter !== "all" && <span className="side-fdot" aria-hidden />}
          </button>
          {/* 常驻挂载: 关闭时靠 inert + 透明收起, 开合都能走过渡 (原型 .menu) */}
          <div
            ref={filterMenuRef}
            id="agent-filter-menu"
            role="menu"
            aria-label="按 Agent 筛选"
            inert={!filterOpen}
            className={`filter-menu ${filterOpen ? "open" : ""}`}
            onKeyDown={(e) => {
              const items = [...(filterMenuRef.current?.querySelectorAll<HTMLElement>("[role=menuitemradio]") ?? [])];
              const i = items.indexOf(document.activeElement as HTMLElement);
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                const step = e.key === "ArrowDown" ? 1 : items.length - 1;
                items[(Math.max(i, 0) + step) % items.length]?.focus();
              } else if (e.key === "Escape" || e.key === "Tab") {
                // 只关菜单: preventDefault 让收纳卡片等外层 Esc 处理跳过, stopPropagation 不冒到别的层
                e.preventDefault();
                e.stopPropagation();
                closeFilter();
              }
            }}
          >
            <div className="filter-menu-h">按 Agent 筛选</div>
            {AGENT_FILTERS.map((f, i) => (
              <button
                key={f.value}
                type="button"
                role="menuitemradio"
                aria-checked={agentFilter === f.value}
                tabIndex={-1}
                style={{ "--i": i } as CSSProperties}
                onClick={() => {
                  setAgentFilter(f.value);
                  closeFilter();
                }}
              >
                {f.label}
                <Check className="ml-auto h-[14px] w-[14px]" aria-hidden />
              </button>
            ))}
          </div>
        </div>

        {/* 列表体: 群聊段 + 项目 / 最近, 一起滚动 */}
        <div className="min-h-0 flex-1 overflow-y-auto px-2 pb-3">
          {showRooms && (filteredRooms.length > 0 || agentFilter === "rooms") && (
            <>
              <div className="side-sh group">
                <span className="flex-1">群聊</span>
                <button
                  type="button"
                  onClick={() => setRoomModalOpen(true)}
                  className="side-ib sm side-sh-act"
                  title="新建多 Agent 群聊"
                  aria-label="新建群聊"
                >
                  <Plus className="h-[14px] w-[14px]" />
                </button>
              </div>
              {filteredRooms.length === 0 ? (
                <div className="px-[10px] py-4 text-meta text-fg-4">还没有群聊，点「群聊」旁的 + 新建</div>
              ) : (
                filteredRooms.map((r) => {
                  const isActive = activeRoomId === r.roomId;
                  const running = Object.values(liveByRoom[r.roomId] ?? {}).some(
                    (x) => x.state === "running",
                  );
                  const kinds = [...new Set(r.members.map((m) => AGENT_META[normalizeAgentKind(m.agentKind)].badge))];
                  return (
                    <div
                      key={r.roomId}
                      role="button"
                      tabIndex={0}
                      onClick={() => void openRoom(r.roomId)}
                      onKeyDown={(e) => {
                        if (e.target !== e.currentTarget) return;
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          void openRoom(r.roomId);
                        }
                      }}
                      className={`sess-row group relative flex h-8 cursor-pointer items-center gap-2 rounded-md px-2 text-body transition duration-fast ease-out ${
                        isActive ? "sel font-medium" : "text-fg-2 hover:bg-hover hover:text-fg"
                      }`}
                      title={`${r.title} · ${r.cwd} · ${r.members.map((m) => m.alias).join("、")}`}
                    >
                      <Users className="h-[14px] w-[14px] shrink-0 text-fg-3" />
                      <span className="min-w-0 flex-1 truncate">{r.title}</span>
                      <span className="row-tail gap-2">
                        <span className="max-w-[96px] truncate text-meta text-fg-3">{kinds.join(" · ")}</span>
                        {running && <span className="live-dot" />}
                      </span>
                      <button
                        type="button"
                        onClick={(e) => {
                          e.stopPropagation();
                          void deleteRoom(r.roomId);
                        }}
                        className="row-act row-del"
                        title="删除群聊"
                        aria-label={`删除群聊 ${r.title}`}
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>
                  );
                })
              )}
            </>
          )}

          {agentFilter !== "rooms" && (
            <>
              {listMode === "projects" && q === "" && <div className="side-sh">项目</div>}
              <ProjectList searchQuery={query} mode={listMode} />
              {q !== "" && listMode === "projects" && (
                <div className="px-2 py-1 text-meta leading-relaxed text-fg-4">
                  搜索中：会话不按项目分组
                </div>
              )}
            </>
          )}
        </div>

        {/* 底部摘要: 兼容多 Agent 数据源 */}
        <div className="flex h-11 shrink-0 items-center gap-2 px-4 text-meta text-fg-4">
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
