import { useEffect, useRef, useState, type ReactNode } from "react";
import { Button, Input } from "./ui";
import { useProjectsStore, pathEq, type SessionNode, type ProjectNode } from "../store/projects";
import { useSessionStore, type SessionState } from "../store/session";
import { useRoomsStore } from "../store/rooms";
import { useUiStore } from "../store/ui";
import { AGENT_META, normalizeAgentKind, type AgentKind } from "../lib/agent";
import { AgentBadge } from "./AgentBadge";
import { AgentPickerMenu } from "./AgentPickerMenu";
import {
  ChevronRight, ChevronDown, Trash2, Plus,
  MessageSquare, FolderOpen, X, Ellipsis, Pin,
} from "lucide-react";
import {
  isTempProject, parseSessionTs, recentGroupLabel, formatRecentTime,
} from "../lib/projectGroups";

export interface MenuItem {
  label: string;
  icon?: typeof Plus;
  danger?: boolean;
  disabled?: boolean;
  onClick: () => void;
}

// 通用右键菜单: fixed 定位, 点击外部 / ESC 关闭, 视口边缘自动回弹
export function ContextMenu({ x, y, items, onClose }: {
  x: number; y: number; items: MenuItem[]; onClose: () => void;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const close = () => onClose();
    const esc = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("click", close);
    window.addEventListener("contextmenu", close);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("contextmenu", close);
      window.removeEventListener("keydown", esc);
    };
  }, [onClose]);

  useEffect(() => {
    const trigger = document.activeElement;
    menuRef.current?.querySelector<HTMLButtonElement>("button:enabled")?.focus();
    return () => {
      if (trigger instanceof HTMLElement && document.activeElement === document.body) trigger.focus();
    };
  }, []);

  // 视口边缘回弹: 菜单约 160px 宽
  const left = Math.min(x, window.innerWidth - 170);
  const top = Math.min(y, window.innerHeight - items.length * 32 - 16);

  return (
    <div
      ref={menuRef}
      className="popover fixed z-50 min-w-[168px] p-1 view-in-soft"
      style={{ left, top }}
      onClick={(e) => e.stopPropagation()}
    >
      {items.map((item, i) => (
        <button
          key={i}
          disabled={item.disabled}
          onClick={() => {
            if (!item.disabled) item.onClick();
            onClose();
          }}
          className={`flex h-8 w-full items-center gap-2 rounded-md px-3 text-left text-body transition duration-fast ease-out disabled:opacity-40 ${
            item.danger
              ? "text-err hover:bg-[color-mix(in_srgb,var(--err)_10%,transparent)]"
              : "text-fg-2 hover:bg-hover hover:text-fg"
          }`}
        >
          {item.icon && <item.icon className="h-[14px] w-[14px]" />}
          {item.label}
        </button>
      ))}
    </div>
  );
}

// 文件名时间戳 (非标准 ISO, 见 parseSessionTs) → 本地 MM-DD; 解析失败原样返回
function formatTime(ts: string): string {
  const ms = parseSessionTs(ts);
  if (ms === null) return ts;
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

// 会话行标题: preview 首行优先, 回退时间
function sessionTitle(s: SessionNode): string {
  const first = s.preview.split("\n")[0].trim();
  return first || s.file_name;
}

// 打开中会话 (磁盘尚无记录) 的标题: 第一条 user 消息截断, 还没发过消息显示"新会话"
function openSessionTitle(s: SessionState): string {
  const first = s.entries.find((e) => e.kind === "message" && e.role === "user")?.text?.trim();
  return s.sessionName || (first ? first.slice(0, 40) : "新会话") || "新会话";
}

// 打开中但磁盘会话列表里没有的会话: 按 cwd 挂到对应项目下 (新会话未落盘 / 已落盘未刷新)
// 对账用 pathEq (Windows 路径大小写不敏感, pi 与磁盘扫描路径字符串可能不一致)
function openOnlySessions(
  p: { path: string; sessions: SessionNode[] },
  sessionOrder: string[],
  sessions: Record<string, SessionState>
): { sid: string; s: SessionState }[] {
  return sessionOrder
    .map((sid) => ({ sid, s: sessions[sid] }))
    .filter((x): x is { sid: string; s: SessionState } => !!x.s && pathEq(x.s.cwd, p.path))
    .filter((x) => !x.s.sessionPath || !p.sessions.some((ds) => pathEq(ds.session_path, x.s.sessionPath)));
}

// 拍平条目 (搜索模式与最近视图共用): 磁盘会话 / 打开中且磁盘列表查不到的会话
type FlatHit =
  | { kind: "disk"; p: ProjectNode; s: SessionNode }
  | { kind: "open"; p: ProjectNode; sid: string; s: SessionState };

// 会话行 (树模式 + 拍平模式共用): 32px 单行, 前置 Agent 徽标, 右侧状态三态 (工作中呼吸点 /
// 完成未读实心圆点 / 默认时间); 选中底色 ≠ 活跃。最近视图在标题后补灰字项目名 (project)。
// 操作钮叠在状态位上 (index.css .row-tail / .row-act): 悬停或键盘聚焦时互换, 触屏常显, 行高零变化
function SessionRow({
  title,
  leading,
  project,
  hint,
  isActive,
  right,
  onOpen,
  onContext,
}: {
  title: string;
  /** 前置徽标 (Agent 标识) */
  leading?: ReactNode;
  /** 标题后的灰字项目名 (最近视图跨项目平铺时传) */
  project?: string;
  /** hover 提示 (搜索模式显示所属项目) */
  hint?: string;
  isActive: boolean;
  /** 右侧状态位: "spinner" 工作中 / "dot" 完成未读 / 时间字符串 / null 无 (新会话显示弱字) */
  right: "spinner" | "dot" | string | null;
  onOpen: () => void;
  /** 右键菜单: 传出原生事件供定位 */
  onContext: (e: Pick<React.MouseEvent, "clientX" | "clientY">) => void;
}) {
  return (
    <div
      role="button"
      tabIndex={0}
      data-recent={project ? true : undefined}
      className={`sess-row group relative flex cursor-pointer items-center gap-2 rounded-md h-8 px-2 text-body transition duration-fast ease-out ${
        isActive
          ? "sel font-medium"
          : "text-fg-2 hover:bg-hover hover:text-fg"
      }`}
      onClick={onOpen}
      onKeyDown={(e) => {
        // 只响应行本身: 焦点在操作钮上时 Enter 走按钮自己的点击
        if (e.target !== e.currentTarget) return;
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onOpen();
        }
      }}
      onContextMenu={(e) => {
        e.preventDefault();
        onContext(e);
      }}
    >
      {leading}
      <span className="row-title min-w-0 flex-1 truncate" title={hint ?? title}>
        <span className="block truncate">{title}</span>
        {project && <span className="block truncate text-label font-normal text-fg-3" title={project}>{project}</span>}
      </span>
      {/* 右侧状态位: 常驻占位保布局稳定, 悬停 / 键盘聚焦时淡出让位给操作钮 */}
      <span className="row-tail justify-center">
        {right === "spinner" ? (
          // 运行中符号: 呼吸圆点 (全站统一的运行态)
          <span className="live-dot" aria-hidden />
        ) : right === "dot" ? (
          <span className="h-[6px] w-[6px] rounded-full bg-accent" />
        ) : right === null ? (
          <span className="text-meta text-fg-4">新会话</span>
        ) : (
          <span className={right === "需处理" ? "text-label font-medium text-warn" : "text-label tabular-nums text-fg-3"}>{right}</span>
        )}
      </span>
      <button
        onClick={(e) => {
          e.stopPropagation();
          const rect = e.currentTarget.getBoundingClientRect();
          onContext({ clientX: rect.left, clientY: rect.bottom });
        }}
        className="row-act row-del"
        title="会话操作"
        aria-haspopup="true"
        aria-label={`会话操作 ${title}`}
      >
        <Ellipsis className="h-4 w-4" />
      </button>
    </div>
  );
}

// 最近视图每页条数 (「显示更多」步长)
const RECENT_PAGE = 50;
// 临时目录组展开态持久化键 (默认折叠)
const TEMP_GROUP_KEY = "kitsune.tempGroupOpen";

// 项目条目: storeIndex = store 里的下标 (拖拽排序用), -1 = 虚拟项目 (仅承载打开中会话, 不可拖)
type ProjectEntry = { p: ProjectNode; storeIndex: number };

export function ProjectList({
  searchQuery = "",
  mode = "projects",
}: {
  searchQuery?: string;
  mode?: "recent" | "projects";
}) {
  const projects = useProjectsStore((s) => s.projects);
  const loaded = useProjectsStore((s) => s.loaded);
  const error = useProjectsStore((s) => s.error);
  const loadProjects = useProjectsStore((s) => s.loadProjects);
  const toggleProject = useProjectsStore((s) => s.toggleProject);
  const loadMore = useProjectsStore((s) => s.loadMore);
  const removeProject = useProjectsStore((s) => s.removeProject);
  const removeSession = useProjectsStore((s) => s.removeSession);
  const moveProject = useProjectsStore((s) => s.moveProject);

  const sessions = useSessionStore((s) => s.sessions);
  const sessionOrder = useSessionStore((s) => s.sessionOrder);
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const startSession = useSessionStore((s) => s.startSession);
  const setActiveSession = useSessionStore((s) => s.setActiveSession);
  const stopSession = useSessionStore((s) => s.stopSession);
  const reattachSession = useSessionStore((s) => s.reattachSession);
  const removeSessionState = useSessionStore((s) => s.removeSessionState);
  const renameSession = useSessionStore((s) => s.renameSession);
  const agentFilter = useUiStore((s) => s.agentFilter);

  const [ctx, setCtx] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const [picker, setPicker] = useState<{ x: number; y: number; projectPath: string } | null>(null);
  const [startingPath, setStartingPath] = useState<string | null>(null);
  const [renamingPath, setRenamingPath] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [pinnedPaths, setPinnedPaths] = useState<string[]>(() => {
    try {
      const paths: unknown = JSON.parse(localStorage.getItem("kitsune.pinnedSessions") ?? "[]");
      return Array.isArray(paths) ? paths.filter((v): v is string => typeof v === "string") : [];
    } catch { return []; }
  });
  const pinItem = (path: string) => {
    const pinned = pinnedPaths.includes(path);
    return {
      label: pinned ? "取消置顶" : "在最近会话中置顶", icon: Pin,
      onClick: () => {
        const next = pinned ? pinnedPaths.filter((p) => p !== path) : [...pinnedPaths, path];
        setPinnedPaths(next);
        try { localStorage.setItem("kitsune.pinnedSessions", JSON.stringify(next)); } catch { /* 本次窗口仍可用 */ }
      },
    };
  };
  const isPinned = (h: FlatHit) => h.kind === "disk" && pinnedPaths.includes(h.s.session_path);
  const [recentLimit, setRecentLimit] = useState(RECENT_PAGE);
  const [tempOpen, setTempOpen] = useState(() => localStorage.getItem(TEMP_GROUP_KEY) === "1");

  if (!loaded) {
    return <div className="px-2 py-6 text-body text-fg-4">加载中…</div>;
  }
  if (error) {
    return (
      <div className="px-2 py-6 text-body text-fg-2">
        <p>{error}</p>
        <button onClick={loadProjects} className="mt-2 text-fg underline-offset-2 hover:underline">
          重试
        </button>
      </div>
    );
  }

  // 打开中的会话可能属于磁盘上还不存在会话文件的项目 (首次在该目录新建会话):
  // 注入虚拟项目行, 否则新会话在侧边栏无处可挂 (必须在空判断前计算, 否则全空时看不到新会话)
  const virtualProjects: ProjectNode[] = sessionOrder
    .map((sid) => sessions[sid])
    .filter((s): s is SessionState => !!s)
    .filter((s) => !projects.some((p) => pathEq(p.path, s.cwd)))
    .map((s) => ({
      path: s.cwd,
      display_name: s.cwd.split(/[\\/]/).filter(Boolean).pop() || s.cwd,
      expanded: true,
      visibleCount: 5,
      removed: false,
      sessions: [],
    }));
  // 同一 cwd 多个会话只注入一个虚拟项目
  const seenCwd = new Set<string>();
  const uniqueVirtual = virtualProjects.filter((v) => {
    const k = v.path.toLowerCase();
    if (seenCwd.has(k)) return false;
    seenCwd.add(k);
    return true;
  });
  // 磁盘项目在前, 虚拟项目追加在后 (虚拟项目不参与持久化顺序/拖拽)
  const displayProjects = [...projects, ...uniqueVirtual];

  const matchesAgent = (kind?: AgentKind | null) =>
    agentFilter === "all" || normalizeAgentKind(kind) === agentFilter;

  // 拍平数据源 (搜索与最近视图共用): 磁盘会话 + 打开中未落盘, 叠加 Agent 过滤
  const searching = searchQuery.trim() !== "";
  const q = searchQuery.trim().toLowerCase();
  const flatHits: FlatHit[] = displayProjects.flatMap((p) => {
    const projHit = searching && p.display_name.toLowerCase().includes(q);
    const disk = p.sessions
      .filter((s) => matchesAgent(s.agent_kind))
      .filter((s) => !searching || projHit || sessionTitle(s).toLowerCase().includes(q))
      .map((s) => ({ kind: "disk" as const, p, s }));
    const openOnly = openOnlySessions(p, sessionOrder, sessions)
      .filter(({ s }) => matchesAgent(s.agentKind))
      .filter(({ s }) => !searching || projHit || openSessionTitle(s).toLowerCase().includes(q))
      .map(({ sid, s }) => ({ kind: "open" as const, p, sid, s }));
    return [...disk, ...openOnly];
  });

  // 最近视图排序键: 打开中且磁盘列表查不到的会话视为最新 (未落盘 / 扫描未刷新),
  // 同一批内后打开的排前; 磁盘条目用文件 mtime, 缺失时回退文件名时间戳
  const recentRank = (h: FlatHit): number =>
    h.kind === "open"
      ? Number.MAX_SAFE_INTEGER + sessionOrder.indexOf(h.sid)
      : h.s.mtime_ms ?? parseSessionTs(h.s.timestamp) ?? 0;

  // 最近视图: 全量拍平 → 时间降序 → 按页截断 → 今天 / 本周 / 更早分组。
  // 先截断再分组, 保证「显示更多」展开的是全局下一段而不是某一组的尾巴
  const recentSorted =
    mode === "recent" && !searching ? [...flatHits].sort((a, b) => Number(isPinned(b)) - Number(isPinned(a)) || recentRank(b) - recentRank(a)) : [];
  const recentGroups: { label: string; items: FlatHit[] }[] = [];
  for (const h of recentSorted.slice(0, recentLimit)) {
    const label = isPinned(h) ? "置顶" : recentGroupLabel(recentRank(h));
    const tail = recentGroups[recentGroups.length - 1];
    if (tail && tail.label === label) tail.items.push(h);
    else recentGroups.push({ label, items: [h] });
  }

  if (projects.length === 0 && uniqueVirtual.length === 0) {
    return (
      <div className="px-2 py-6 text-body text-fg-4">
        {mode === "recent" ? "还没有任何会话。在对话区开始第一段对话即可。" : "暂无项目。在对话区选择项目即可开始。"}
      </div>
    );
  }

  // 移除虚拟项目 = 关闭该 cwd 下全部打开会话 (无磁盘记录可删, 会话关完项目自然消失)
  const stopAllCwdSessions = (cwd: string) => {
    // 移除项目 = 关掉该 cwd 全部打开会话: 停进程 + 真删 state (不然 detached 会留在侧边栏)
    sessionOrder.filter((sid) => sessions[sid]?.cwd === cwd).forEach((sid) => {
      stopSession(sid);
      removeSessionState(sid);
    });
  };

  // 点击会话: 已打开 → 切换; 未打开 → 加载历史
  // openId 对账用 pathEq: pi 返回的 sessionFile 与磁盘扫描路径可能大小写/分隔符不一致
  const handleOpenSession = async (projectPath: string, s: SessionNode) => {
    useRoomsStore.getState().closeActiveRoom();
    const openId = sessionOrder.find((sid) => pathEq(sessions[sid]?.sessionPath, s.session_path));
    if (openId) {
      // 快路径: 同步切换 + 渲染缓存 entries (即使 detached 也先显示), detached 时后台 reattach
      setActiveSession(openId);
      if (sessions[openId]?.detached) {
        void reattachSession(openId, projectPath, s.session_path, s.agent_kind);
      }
      return;
    }
    // 慢路径: 无缓存首次打开 (UI 立即切 + loading 占位, 不阻塞 await)
    setStartingPath(s.session_path);
    try {
      await startSession(projectPath, { sessionPath: s.session_path, agentKind: s.agent_kind });
    } catch (e) {
      console.error("加载会话失败", e);
    }
    setStartingPath(null);
  };

  const handleNewSession = async (projectPath: string, agentKind: AgentKind) => {
    useRoomsStore.getState().closeActiveRoom();
    setStartingPath(projectPath);
    try {
      await startSession(projectPath, { agentKind });
    } catch (e) {
      console.error("新建会话失败", e);
    }
    setStartingPath(null);
  };

  // 删除会话: 若正在使用则先停 runtime, 再删文件
  const handleDeleteSession = async (projectPath: string, s: SessionNode) => {
    const openId = sessionOrder.find((sid) => pathEq(sessions[sid]?.sessionPath, s.session_path));
    if (openId) {
      await stopSession(openId); // 停进程 + detach
      removeSessionState(openId); // 真删 state (磁盘文件要删, detached entries 留着无意义)
    }
    await removeSession(projectPath, s.session_path);
  };

  // 重命名: 仅对已打开的会话生效 (走 pi RPC set_session_name)
  const submitRename = async () => {
    if (!renamingPath || !renameValue.trim()) {
      setRenamingPath(null);
      return;
    }
    const openId = sessionOrder.find((sid) => pathEq(sessions[sid]?.sessionPath, renamingPath));
    if (openId) await renameSession(openId, renameValue.trim());
    setRenamingPath(null);
  };

  /**
   * 拍平行渲染 (搜索模式与最近视图共用): 打开 / 删除 / 右键菜单与搜索模式完全一致,
   * 只多一个可选徽标与时间格式开关。提前把 union 判别成明确分支变量: 回调闭包内
   * TS 对 hit.kind 收窄不可靠 (沿用原搜索模式的写法)。
   */
  const renderFlatRow = (
    hit: FlatHit,
    opts?: { timeMode?: "date" | "recent"; showProject?: boolean }
  ) => {
    const diskHit = hit.kind === "disk" ? hit : null;
    const openHit = hit.kind === "open" ? hit : null;
    const title = diskHit ? sessionTitle(diskHit.s) : openSessionTitle(openHit!.s);
    // 磁盘会话: 查它是否已在打开列表; 打开中会话: sid 本身
    const openId = diskHit
      ? sessionOrder.find((sid) => pathEq(sessions[sid]?.sessionPath, diskHit.s.session_path))
      : openHit!.sid;
    const isActive = openId === activeSessionId;
    const live = openId ? sessions[openId] : undefined;
    const right: "spinner" | "dot" | string | null =
      live && (live.promptRequests.length || live.permissionRequests.length) ? "需处理" :
      openId && sessions[openId]?.isStreaming
        ? "spinner"
        : openId && sessions[openId]?.hasUnread
          ? "dot"
          : diskHit
            ? opts?.timeMode === "recent"
              ? formatRecentTime(recentRank(diskHit))
              : formatTime(diskHit.s.timestamp)
            : null;
    const agentKind = diskHit ? diskHit.s.agent_kind : openHit!.s.agentKind;
    // 最近视图第二行展示项目，项目树和搜索结果保留 Agent 徽标。
    const showProject = Boolean(opts?.showProject);
    return (
      <SessionRow
        key={diskHit ? diskHit.s.session_path : `open:${openHit!.sid}`}
        leading={showProject ? undefined : <AgentBadge kind={agentKind} />}
        project={showProject ? hit.p.display_name : undefined}
        title={live?.sessionName || title}
        hint={
          showProject
            ? `${title}\n${AGENT_META[normalizeAgentKind(agentKind)].badge} · ${hit.p.display_name}`
            : hit.p.display_name
        }
        isActive={isActive}
        right={right}
        onOpen={() => {
          useRoomsStore.getState().closeActiveRoom();
          if (diskHit) void handleOpenSession(diskHit.p.path, diskHit.s);
          else setActiveSession(openHit!.sid);
        }}
        onContext={(e) => {
          if (diskHit) {
            const open = sessionOrder.find((sid) =>
              pathEq(sessions[sid]?.sessionPath, diskHit.s.session_path),
            );
            setCtx({
              x: e.clientX, y: e.clientY,
              items: [
                pinItem(diskHit.s.session_path),
                { label: "打开", icon: FolderOpen, onClick: () => handleOpenSession(diskHit.p.path, diskHit.s) },
                {
                  label: "重命名",
                  icon: MessageSquare,
                  disabled: !open,
                  onClick: () => {
                    setRenamingPath(diskHit.s.session_path);
                    setRenameValue(sessionTitle(diskHit.s));
                  },
                },
                {
                  label: "删除会话",
                  icon: Trash2,
                  danger: true,
                  onClick: () => handleDeleteSession(diskHit.p.path, diskHit.s),
                },
              ],
            });
          } else {
            const o = openHit!;
            setCtx({
              x: e.clientX, y: e.clientY,
              items: [
                { label: "打开", icon: FolderOpen, onClick: () => setActiveSession(o.sid) },
                {
                  label: "删除会话",
                  icon: Trash2,
                  danger: true,
                  onClick: () => {
                    stopSession(o.sid);
                    removeSessionState(o.sid);
                  },
                },
              ],
            });
          }
        }}
      />
    );
  };

  /**
   * 项目行渲染 (主列表与临时目录组共用): draggable 只在主列表为 true。
   * 虚拟项目 (storeIndex = -1) 与临时目录组的项目都不参与持久化排序。
   */
  const renderProjectNode = (entry: ProjectEntry, draggable: boolean) => {
    const { p, storeIndex } = entry;
    const isVirtual = storeIndex < 0;
    const filteredDisk = p.sessions.filter((s) => matchesAgent(s.agent_kind));
    const filteredOpen = openOnlySessions(p, sessionOrder, sessions).filter(({ s }) => matchesAgent(s.agentKind));
    return (
      <div
        key={p.path}
        draggable={draggable}
        onDragStart={(e) => {
          if (!draggable) return;
          setDragIndex(storeIndex);
          e.dataTransfer.effectAllowed = "move";
        }}
        // 非拖拽区不 preventDefault: 浏览器不把它当有效放置目标, drop 不会落进来
        onDragOver={(e) => {
          if (!draggable) return;
          e.preventDefault();
        }}
        onDrop={(e) => {
          if (!draggable) return;
          e.preventDefault();
          if (dragIndex !== null && dragIndex !== storeIndex) moveProject(dragIndex, storeIndex);
          setDragIndex(null);
        }}
        className="mb-1"
      >
        {/* 项目行: 操作钮绝对定位叠在会话数上, 不参与流式布局 (0b31a75 防行高跳动的延续) */}
        <div
          role="button"
          tabIndex={0}
          aria-expanded={p.expanded}
          className="sess-row group relative flex cursor-pointer items-center gap-2 rounded-md h-8 px-2 text-body transition duration-fast ease-out hover:bg-hover hover:text-fg"
          onClick={() => toggleProject(p.path)}
          onKeyDown={(e) => {
            if (e.target !== e.currentTarget) return;
            if (e.key === "Enter" || e.key === " ") {
              e.preventDefault();
              toggleProject(p.path);
            }
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            const px = e.clientX;
            const py = e.clientY;
            setCtx({
              x: px, y: py,
              items: isVirtual
                ? [
                    { label: "新建会话", icon: Plus, onClick: () => setPicker({ x: px, y: py, projectPath: p.path }) },
                    { label: "移除项目", icon: X, danger: true, onClick: () => stopAllCwdSessions(p.path) },
                  ]
                : [
                    { label: "新建会话", icon: Plus, onClick: () => setPicker({ x: px, y: py, projectPath: p.path }) },
                    { label: "移除项目", icon: X, danger: true, onClick: () => removeProject(p.path) },
                  ],
            });
          }}
        >
          {p.expanded ? (
            <ChevronDown className="h-4 w-4 shrink-0 text-fg-3 transition duration-fast ease-out group-hover:text-fg" />
          ) : (
            <ChevronRight className="h-4 w-4 shrink-0 text-fg-3 transition duration-fast ease-out group-hover:text-fg" />
          )}
          <span
            className="row-title min-w-0 flex-1 truncate font-medium text-fg-2 transition duration-fast ease-out group-hover:text-fg"
            title={p.path}
          >
            {p.display_name}
          </span>
          {/* 会话计数: 悬停 / 键盘聚焦时淡出让位给操作钮 */}
          <span className="row-tail pr-1 text-label tabular-nums text-fg-3">
            {filteredDisk.length + filteredOpen.length}
          </span>
          {/* 浮现操作钮 (绝对定位, 不撑高行) */}
          <span className="row-act wide gap-1">
            <button
              onClick={(e) => {
                e.stopPropagation();
                const rect = e.currentTarget.getBoundingClientRect();
                setPicker({ x: rect.left, y: rect.bottom + 6, projectPath: p.path });
              }}
              className="rounded p-1 text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-fg"
              title="新建会话 (选择 Agent)"
            >
              <Plus className="h-3 w-3" />
            </button>
            <button
              onClick={(e) => {
                e.stopPropagation();
                isVirtual ? stopAllCwdSessions(p.path) : removeProject(p.path);
              }}
              className="rounded p-1 text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-err"
              title="移除项目"
            >
              <X className="h-3 w-3" />
            </button>
          </span>
        </div>

        {/* 会话列表: 最近 5 个, 点省略号每次 +7 */}
        {p.expanded && (
          <div className="ml-4 pl-2">
            {filteredDisk.slice(0, p.visibleCount).map((s) => {
              const openId = sessionOrder.find((sid) => pathEq(sessions[sid]?.sessionPath, s.session_path));
              const isActive = openId === activeSessionId;
              const isLoading = startingPath === s.session_path;
              const right: "spinner" | "dot" | string | null = isLoading || (openId && sessions[openId]?.isStreaming)
                ? "spinner"
                : openId && sessions[openId]?.hasUnread
                  ? "dot"
                  : formatTime(s.timestamp);
              return (
                <SessionRow
                  key={s.session_path}
                  leading={<AgentBadge kind={s.agent_kind} />}
                  title={(openId && sessions[openId]?.sessionName) || sessionTitle(s)}
                  isActive={isActive}
                  right={right}
                  onOpen={() => handleOpenSession(p.path, s)}
                  onContext={(e) => {
                    const open = sessionOrder.find((sid) => pathEq(sessions[sid]?.sessionPath, s.session_path));
                    setCtx({
                      x: e.clientX, y: e.clientY,
                      items: [
                        pinItem(s.session_path),
                        { label: "打开", icon: FolderOpen, onClick: () => handleOpenSession(p.path, s) },
                        {
                          label: "重命名",
                          icon: MessageSquare,
                          disabled: !open,
                          onClick: () => { setRenamingPath(s.session_path); setRenameValue(sessionTitle(s)); },
                        },
                        { label: "删除会话", icon: Trash2, danger: true, onClick: () => handleDeleteSession(p.path, s) },
                      ],
                    });
                  }}
                />
              );
            })}
            {filteredDisk.length > p.visibleCount && (
              <button
                onClick={() => loadMore(p.path)}
                className="w-full rounded-md py-1 pl-2 text-left text-meta text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-fg"
              >
                显示更多 ({filteredDisk.length - p.visibleCount})…
              </button>
            )}
            {/* 打开中但磁盘列表没有的会话 (新会话未落盘 / 已落盘未刷新): 直接可点回 */}
            {filteredOpen.map(({ sid, s }) => (
              <SessionRow
                key={`open:${sid}`}
                leading={<AgentBadge kind={s.agentKind} />}
                title={openSessionTitle(s)}
                isActive={sid === activeSessionId}
                right={s.isStreaming ? "spinner" : s.hasUnread ? "dot" : null}
                onOpen={() => {
                  useRoomsStore.getState().closeActiveRoom();
                  setActiveSession(sid);
                }}
                onContext={(e) => {
                  setCtx({
                    x: e.clientX, y: e.clientY,
                    items: [
                      { label: "打开", icon: FolderOpen, onClick: () => setActiveSession(sid) },
                      {
                        label: "删除会话",
                        icon: Trash2,
                        danger: true,
                        onClick: () => {
                          stopSession(sid);
                          removeSessionState(sid);
                        },
                      },
                    ],
                  });
                }}
              />
            ))}
          </div>
        )}
      </div>
    );
  };

  // 项目树分两段: 主列表 (参与拖拽排序) + 底部「临时目录」折叠组 (不参与)
  // 选中特定 Agent 过滤时, 隐藏该 Agent 下无会话的项目
  const allEntries: ProjectEntry[] = [
    ...projects.map((p, storeIndex) => ({ p, storeIndex })),
    ...uniqueVirtual.map((p) => ({ p, storeIndex: -1 })),
  ].filter(({ p }) => {
    if (agentFilter === "all") return true;
    const hasDisk = p.sessions.some((s) => matchesAgent(s.agent_kind));
    const hasOpen = openOnlySessions(p, sessionOrder, sessions).some(({ s }) => matchesAgent(s.agentKind));
    return hasDisk || hasOpen;
  });
  const mainEntries = allEntries.filter(({ p }) => !isTempProject(p.path, p.display_name));
  const tempEntries = allEntries.filter(({ p }) => isTempProject(p.path, p.display_name));

  return (
    // 不自带滚动: SessionPane 的列表体把群聊段和这里一起滚
    <div>
      {/* 搜索模式: 两种视图共用的平铺过滤结果 (不分组) */}
      {searching && (
        <div className="space-y-1 py-1">
          {flatHits.length === 0 ? (
            <div className="px-3 py-4 text-meta text-fg-4">无匹配会话</div>
          ) : (
            flatHits.map((hit) => renderFlatRow(hit))
          )}
        </div>
      )}

      {/* 最近视图 (design §6): 跨项目按修改时间降序, 今天 / 本周 / 更早分组, 单行 = 徽标 + 标题 + 灰字项目名 + 三态 */}
      {!searching && mode === "recent" && (
        <div className="flex flex-col">
          {recentGroups.length === 0 ? (
            <div className="px-3 py-4 text-meta text-fg-4">暂无会话</div>
          ) : (
            recentGroups.map((g) => (
              <div key={g.label}>
                <div className="sess-grp">{g.label}</div>
                {g.items.map((h) => renderFlatRow(h, { timeMode: "recent", showProject: true }))}
              </div>
            ))
          )}
          {recentSorted.length > recentLimit && (
            <button
              onClick={() => setRecentLimit((n) => n + RECENT_PAGE)}
              className="w-full rounded-md py-1 pl-2 text-left text-meta text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-fg"
            >
              显示更多 ({recentSorted.length - recentLimit})…
            </button>
          )}
        </div>
      )}

      {/* 项目视图: 主列表 + 临时目录组 */}
      {!searching && mode === "projects" && (
        <>
          {mainEntries.length === 0 && tempEntries.length === 0 && (
            <div className="px-3 py-4 text-meta text-fg-4">当前筛选下暂无会话</div>
          )}
          {mainEntries.map((entry) => renderProjectNode(entry, entry.storeIndex >= 0))}
          {tempEntries.length > 0 && (
            // 临时目录组 (design §6): UUID / AppData 下的项目收进底部, 默认折叠, 展开态持久化
            <div className="mt-3 border-t border-dashed border-line-2 pt-2">
              <button
                onClick={() => {
                  setTempOpen((v) => {
                    const next = !v;
                    try {
                      localStorage.setItem(TEMP_GROUP_KEY, next ? "1" : "0");
                    } catch { /* ignore */ }
                    return next;
                  });
                }}
                className="flex h-[30px] w-full cursor-pointer items-center gap-2 rounded-md px-2 text-body text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-fg-2"
                title="临时目录（自动收起，不参与排序）"
              >
                {tempOpen ? (
                  <ChevronDown className="h-4 w-4 shrink-0" />
                ) : (
                  <ChevronRight className="h-4 w-4 shrink-0" />
                )}
                <span className="min-w-0 flex-1 truncate text-left text-fg-4">临时目录</span>
                <span className="shrink-0 pr-1 text-label tabular-nums text-fg-4">
                  {tempEntries.length}
                </span>
              </button>
              {tempOpen && tempEntries.map((entry) => renderProjectNode(entry, false))}
            </div>
          )}
        </>
      )}

      {ctx && <ContextMenu {...ctx} onClose={() => setCtx(null)} />}
      {picker && (
        <AgentPickerMenu
          x={picker.x}
          y={picker.y}
          onPick={(kind) => void handleNewSession(picker.projectPath, kind)}
          onClose={() => setPicker(null)}
        />
      )}

      {/* 重命名输入: 会话行内联编辑 */}
      {renamingPath && (
        <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/30">
          <div className="w-80 rounded-xl border border-edge bg-popover p-5 shadow-lg view-in-soft">
            <p className="mb-3 text-lead font-semibold text-fg">重命名会话</p>
            <Input
              autoFocus
              value={renameValue}
              onChange={(e) => setRenameValue(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && submitRename()}
              placeholder="会话名称"
            />
            <div className="mt-4 flex justify-end gap-2">
              <Button onClick={() => setRenamingPath(null)}>取消</Button>
              <Button variant="primary" onClick={submitRename}>
                确定
              </Button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
