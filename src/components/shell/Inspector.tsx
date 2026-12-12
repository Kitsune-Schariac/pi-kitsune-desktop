import {
  createRef,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from "react";
import { Activity, Bot, FolderTree, GitBranch, PanelRight, Pin, X } from "lucide-react";
import { useSessionStore } from "../../store/session";
import { useGitStore } from "../../store/git";
import { useFleetStore, parseSessionUuid } from "../../store/fleet";
import { useBridgeStore } from "../../store/bridge";
import { useRoomsStore } from "../../store/rooms";
import { useFleetStreamEntries } from "../../hooks/useFleetStreamEntries";
import { useUiStore, type InspectorTab } from "../../store/ui";
import { useResizableWidth } from "../../hooks/useResizableWidth";
import { GitSidebarPanel } from "../GitSidebarPanel";
import { FleetSidebarPanel } from "../FleetSidebarPanel";
import { StepDetail } from "../inspector/StepDetail";
import { SessionOverview } from "../inspector/SessionOverview";
import { FilesSidebarPanel } from "../inspector/FilesSidebarPanel";
import { Segmented } from "../ui";
import { RoomDockFooter, SessionDockFooter } from "./DockFooter";

// 收纳入口按钮: 卡片量它的位置做展开起点, 收起后焦点也回到它 (同一时刻只有单聊或群聊一个顶行挂着它)
export const faceRef = createRef<HTMLButtonElement>();

export type DockStatus = "idle" | "running" | "attention";
const STATUS_LABEL: Record<DockStatus, string> = { idle: "空闲", running: "运行中", attention: "需处理" };

/** 右上角收纳入口: 常驻显示会话状态, 点击展开 / 收起卡片 (展开时焦点进卡片) */
export function DockFace({ status }: { status: DockStatus }) {
  const open = useUiStore((s) => s.inspectorOpen);
  const setInspectorOpen = useUiStore((s) => s.setInspectorOpen);
  return (
    <button
      ref={faceRef}
      type="button"
      className="dock-face"
      aria-expanded={open}
      aria-controls="dock-panel"
      title="会话面板"
      onClick={() => setInspectorOpen(!open, { focus: true })}
    >
      {status === "running" ? <span className="live-dot" /> : <span className={`dock-face-dot ${status}`} />}
      <span>{open ? "返回对话" : status === "idle" ? "会话面板" : STATUS_LABEL[status]}</span>
      <PanelRight className="h-4 w-4" />
    </button>
  );
}

// 钉住时对话列与输入卡要平移让位: 改 data-dock 前后各量一次左缘, 用 transform 反向补间 (FLIP)
const FLIP_TARGETS = [".chat-col", ".composer-dock"];
let flipRaf = 0;

function measureFlip(main: HTMLElement) {
  const out: { el: HTMLElement; left: number }[] = [];
  for (const sel of FLIP_TARGETS) {
    const el = main.querySelector<HTMLElement>(sel);
    // 含当前 transform: 上一次让位还没播完时从当前帧接着走
    if (el) out.push({ el, left: el.getBoundingClientRect().left });
  }
  return out;
}

function playFlip(before: { el: HTMLElement; left: number }[]) {
  cancelAnimationFrame(flipRaf);
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  for (const { el, left } of before) {
    el.style.transition = "none";
    el.style.transform = "";
    const dx = reduce ? 0 : left - el.getBoundingClientRect().left;
    if (dx) el.style.transform = `translateX(${dx}px)`;
  }
  if (reduce) return;
  // 强制回流把反向位移落成起点帧, 下一帧再放开过渡
  void document.body.offsetWidth;
  flipRaf = requestAnimationFrame(() => {
    for (const { el } of before) {
      if (!el.style.transform) continue;
      el.style.transition = "transform 320ms var(--ease)";
      el.style.transform = "";
      const onEnd = (e: TransitionEvent) => {
        if (e.target !== el || e.propertyName !== "transform") return;
        el.style.transition = "";
        el.removeEventListener("transitionend", onEnd);
      };
      el.addEventListener("transitionend", onEnd);
    }
  });
}

/**
 * 右上角收纳卡片 (原检查器列): 概览 / 文件 / Git / 代理四个页签 + 会话操作底栏。
 * - 外壳常驻挂载 (有活动会话或群聊时), 这样才有收起态可以从入口「长出来」; 页签内容只在展开时挂载,
 *   收起动画结束后卸载 (代理页签的计时与预算轮询随之停止, 与改前「收起即卸载」一致)
 * - 呈现: 浮在对话上 (float) 或固定面板，下次启动时自动展开 (pinned, 对话列与输入卡让位); 对话区剩余宽度不足 480 时钉住暂时失效
 * - 状态写回 main 元素: data-dock="closed|float|pinned" 与 --dock-w / --dock-top, 让位与通知条位移走 CSS
 * - 动画只动 transform / opacity: 底面 (.dock-bg) 从入口缩放长出, 内容 (.dock-pnl) 在底面长到九成后错峰淡入
 */
export function Inspector() {
  const open = useUiStore((s) => s.inspectorOpen);
  const pinned = useUiStore((s) => s.dockPinned);
  const focusOnOpen = useUiStore((s) => s.focusDockOnOpen);
  const inspectorTab = useUiStore((s) => s.inspectorTab);
  const setInspectorTab = useUiStore((s) => s.setInspectorTab);
  const toggleDockPinned = useUiStore((s) => s.toggleDockPinned);

  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const isSwitching = useSessionStore((s) => s.isSwitching);
  const sessionCwd = useSessionStore((s) => {
    const id = s.activeSessionId;
    return id ? s.sessions[id]?.cwd : undefined;
  });
  const roomCwd = useRoomsStore((s) =>
    s.activeRoomId ? s.metaById[s.activeRoomId]?.cwd : undefined,
  );
  const cwd = roomCwd ?? sessionCwd;
  const callsById = useBridgeStore((s) => s.callsById);
  const bridgeActiveCount = useMemo(
    () => Object.values(callsById).filter((c) => c.status === "running").length,
    [callsById],
  );

  // 概览页签的选中步骤: 支持单聊会话与当前群聊成员的隐藏会话下钻
  const selectedStepId = useUiStore((s) => s.selectedStepId);
  const activeRoom = useRoomsStore((s) =>
    s.activeRoomId ? s.metaById[s.activeRoomId] ?? null : null,
  );
  const allSessions = useSessionStore((s) => s.sessions);
  const selectedEntry = useMemo(() => {
    if (!selectedStepId) return null;
    if (activeRoom) {
      for (const m of activeRoom.members) {
        const found = allSessions[m.workerSessionId]?.entries.find(
          (e) => e.id === selectedStepId && e.kind === "tool",
        );
        if (found) return found;
      }
    }
    if (activeSessionId) {
      return (
        allSessions[activeSessionId]?.entries.find(
          (e) => e.id === selectedStepId && e.kind === "tool",
        ) ?? null
      );
    }
    return null;
  }, [selectedStepId, activeRoom, activeSessionId, allSessions]);
  const gitStatus = useGitStore((s) => (cwd ? s.statusByCwd[cwd] ?? null : null));
  const gitReady = gitStatus !== null;
  const gitIsRepo = gitStatus?.is_repo ?? false;
  const gitChangeCount = gitStatus?.files.length ?? 0;

  // 代理活动数: stream running + 本会话 artifact running (无活动会话时计全局 artifact)
  const runs = useFleetStore((s) => s.runs);
  const sessionPath = useSessionStore((s) => {
    const id = s.activeSessionId;
    return id ? s.sessions[id]?.sessionPath : null;
  });
  const currentUuid = useMemo(() => parseSessionUuid(sessionPath), [sessionPath]);
  const streamEntries = useFleetStreamEntries();
  const agentActiveCount = useMemo(() => {
    const streamRunning = streamEntries.filter((e) => e.state === "running").length;
    if (!activeSessionId) {
      return runs.filter((r) => r.active).length + bridgeActiveCount;
    }
    if (currentUuid === "") {
      return streamRunning + bridgeActiveCount;
    }
    const localArtifactActive = runs.filter(
      (r) => r.active && r.session_id === currentUuid,
    ).length;
    return streamRunning + localArtifactActive + bridgeActiveCount;
  }, [activeSessionId, currentUuid, streamEntries, runs, bridgeActiveCount]);

  const { width, dragging, onDragStart } = useResizableWidth({
    storageKey: "kitsune.rightPanelWidth",
    defaultValue: 380,
    min: 300,
    max: 760,
    direction: -1,
  });

  const asideRef = useRef<HTMLElement>(null);
  const bgRef = useRef<HTMLDivElement>(null);
  const [mainW, setMainW] = useState(0);
  // 双栏至少保留 480px 对话宽度，极窄时改为带返回入口的独立面板。
  const chatReserve = 480 + 16;
  const canPin = mainW >= chatReserve + 300;
  const dockW = canPin ? Math.min(width, mainW - chatReserve) : Math.max(0, mainW - 16);
  const mode: "closed" | "float" | "pinned" = !open ? "closed" : pinned && canPin ? "pinned" : "float";

  // 页签内容挂载: 展开立即挂, 收起等底面淡出结束再卸 (渲染期同步置真, 展开首帧就有内容)
  const [contentMounted, setContentMounted] = useState(open);
  if (open && !contentMounted) setContentMounted(true);
  const openRef = useRef(open);
  openRef.current = open;
  const mountedRef = useRef(contentMounted);
  mountedRef.current = contentMounted;

  // 收起态的起点矩形: 入口按钮每边内缩 4px (卡片收起末尾缩进入口下面, 不在入口外露出方角)
  const updateCtf = () => {
    const aside = asideRef.current;
    const face = faceRef.current;
    if (!aside || !face) return;
    const d = aside.getBoundingClientRect();
    const f = face.getBoundingClientRect();
    if (!d.width || !d.height || !f.width) return;
    const fullyClosed = !openRef.current && !mountedRef.current;
    // 完全收起时改起点不做过渡: 否则调窗口大小后下次展开会从旧位置飞过来
    if (fullyClosed) aside.classList.add("nt");
    aside.style.setProperty(
      "--ctf",
      `translate(${f.left - d.left + 4}px, ${f.top - d.top + 4}px) scale(${(f.width - 8) / d.width}, ${(f.height - 8) / d.height})`,
    );
    if (fullyClosed) {
      void aside.offsetWidth;
      requestAnimationFrame(() => aside.classList.remove("nt"));
    }
  };

  // 观察主区、头部、入口与卡片自身: 主区宽决定能否钉住, 头部高决定卡片顶边, 其余决定起点矩形。
  // 单聊 / 群聊 / 切换中三种头部会换掉入口元素, 所以按头部身份重新绑定
  const headKey = `${activeRoom?.roomId ?? ""}|${activeSessionId ?? ""}|${isSwitching}`;
  useLayoutEffect(() => {
    const aside = asideRef.current;
    const main = aside?.parentElement;
    if (!aside || !main) return;
    const head = main.querySelector<HTMLElement>(".stage-head");
    const measure = () => {
      setMainW(main.clientWidth);
      // 单聊顶行 48 / 群聊顶行 + 成员条, 卡片在头部之下留 4px
      main.style.setProperty("--dock-top", `${(head?.offsetHeight ?? 48) + 4}px`);
      updateCtf();
    };
    const ro = new ResizeObserver(measure);
    ro.observe(main);
    ro.observe(aside);
    if (head) ro.observe(head);
    if (faceRef.current) ro.observe(faceRef.current);
    measure();
    return () => ro.disconnect();
  }, [headKey]); // eslint-disable-line react-hooks/exhaustive-deps

  // 窗口缩放不是转场: 缩放期间 canPin 翻转不做让位动画
  const resizingRef = useRef(false);
  useEffect(() => {
    let t = 0;
    const onResize = () => {
      resizingRef.current = true;
      window.clearTimeout(t);
      t = window.setTimeout(() => (resizingRef.current = false), 200);
    };
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("resize", onResize);
      window.clearTimeout(t);
    };
  }, []);

  // 呈现状态写回 main (宽度拖拽时高频变化, 走 DOM 属性不触发 App 重渲染);
  // 进出钉住态时 FLIP 平移对话列与输入卡, 宽度拖拽与窗口缩放时直接落位
  const lastModeRef = useRef<string | null>(null);
  useLayoutEffect(() => {
    const main = asideRef.current?.parentElement;
    if (!main || mainW === 0) return;
    const prev = lastModeRef.current;
    const flip =
      prev !== null && prev !== mode && (prev === "pinned" || mode === "pinned") && !dragging && !resizingRef.current;
    const before = flip ? measureFlip(main) : null;
    main.dataset.dock = mode;
    main.toggleAttribute("data-split", open && canPin);
    main.style.setProperty("--dock-w", `${dockW}px`);
    lastModeRef.current = mode;
    if (before) playFlip(before);
  }, [mode, dockW, dragging, mainW]);

  // 卸载 (会话关闭) 时清掉写在 main 上的状态, 对话列回到不让位
  useLayoutEffect(() => {
    const main = asideRef.current?.parentElement;
    return () => {
      if (!main) return;
      delete main.dataset.dock;
      main.removeAttribute("data-split");
      main.style.removeProperty("--dock-w");
      main.style.removeProperty("--dock-top");
    };
  }, []);

  // 收起: 等底面 opacity 过渡结束 (再加 400ms 兜底) 卸载页签内容
  useEffect(() => {
    if (open) return;
    const bg = bgRef.current;
    let done = false;
    const finish = () => {
      if (done) return;
      done = true;
      setContentMounted(false);
    };
    const onEnd = (e: TransitionEvent) => {
      if (e.target === bg && e.propertyName === "opacity") finish();
    };
    bg?.addEventListener("transitionend", onEnd);
    const t = window.setTimeout(finish, 400);
    return () => {
      bg?.removeEventListener("transitionend", onEnd);
      window.clearTimeout(t);
    };
  }, [open]);

  // 焦点: 点入口展开 → 移到当前页签 (不等动画结束); 收起时焦点若在卡片里 → 回到入口
  const wasOpenRef = useRef(open);
  useLayoutEffect(() => {
    if (open && focusOnOpen) {
      asideRef.current
        ?.querySelector<HTMLElement>('.dock-head [aria-selected="true"]')
        ?.focus({ preventScroll: true });
      useUiStore.getState().consumeDockFocus();
    }
    if (wasOpenRef.current && !open && asideRef.current?.contains(document.activeElement)) {
      faceRef.current?.focus({ preventScroll: true });
    }
    wasOpenRef.current = open;
  }, [open, focusOnOpen]);

  // Esc 收起: 只在浮层态、且焦点在卡片里或就是入口时。卡片里的二级视图 (Git 详情、代理运行详情、
  // 文件预览) 同在 window 冒泡阶段监听, 消化了 Esc 会 preventDefault —— 监听顺序随各自重新注册而变,
  // 所以等这次派发结束再看 defaultPrevented; 设置窗的对话框、下拉在更内层 stopPropagation, 根本到不了这里
  useEffect(() => {
    if (mode !== "float") return;
    let t = 0;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      const aside = asideRef.current;
      const a = document.activeElement;
      if (!aside || !(aside.contains(a) || a === faceRef.current)) return;
      window.clearTimeout(t);
      t = window.setTimeout(() => {
        if (e.defaultPrevented) return;
        if (aside.contains(document.activeElement)) faceRef.current?.focus({ preventScroll: true });
        useUiStore.getState().setInspectorOpen(false);
      });
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.clearTimeout(t);
    };
  }, [mode]);

  const tabs: { key: InspectorTab; label: string; icon: ReactNode; disabled?: boolean; badge?: ReactNode }[] = [
    { key: "overview", label: "概览", icon: <Activity className="h-[13px] w-[13px]" /> },
    { key: "files", label: "文件", icon: <FolderTree className="h-[13px] w-[13px]" /> },
    {
      key: "git",
      label: "Git",
      icon: <GitBranch className="h-[13px] w-[13px]" />,
      disabled: gitReady && !gitIsRepo,
      badge:
        gitReady && gitIsRepo && gitChangeCount > 0 ? (
          <span className="tabular-nums text-meta text-fg-4">
            {gitChangeCount}
          </span>
        ) : null,
    },
    {
      key: "agents" as const,
      label: "代理",
      icon: <Bot className="h-[13px] w-[13px]" />,
      badge: agentActiveCount > 0 ? <span className="live-dot" /> : null,
    },
  ];

  // 钉住偏好开着但窗口太窄时仍允许取消; 只有「想钉住但放不下」时按钮失效
  const pinBlocked = !canPin && !pinned;
  const pinTitle = !canPin
    ? pinned
      ? "窗口太窄，暂时浮在对话上（点击取消钉住）"
      : "窗口太窄，暂时浮在对话上"
    : pinned
      ? "取消固定，按 Esc 可收起"
      : "固定面板，下次启动时自动展开";

  return (
    <aside
      ref={asideRef}
      className="dock"
      data-open={open || undefined}
      inert={!open}
      aria-hidden={!open || undefined}
    >
      <div ref={bgRef} className="dock-bg" />
      <div className="dock-pnl" id="dock-panel" role="region" aria-label="会话面板">
        <div className="dock-head stg" style={{ "--i": 0 } as CSSProperties}>
          <Segmented
            size="sm"
            fill
            className="flex-1"
            value={inspectorTab}
            onChange={setInspectorTab}
            ariaLabel="会话面板页签"
            options={tabs.map(({ key, label, icon, disabled, badge }) => ({
              value: key,
              disabled,
              title: disabled ? "非 Git 仓库" : label,
              label: (
                <>
                  {icon}
                  <span>{label}</span>
                  {badge}
                </>
              ),
            }))}
          />
          <button
            type="button"
            className="dock-pin"
            aria-pressed={pinned}
            aria-disabled={pinBlocked || undefined}
            title={pinTitle}
            aria-label={pinTitle}
            onClick={() => {
              if (!pinBlocked) toggleDockPinned();
            }}
          >
            <Pin className="h-4 w-4" />
          </button>
          <button className="dock-pin" aria-label="关闭会话面板" onClick={() => useUiStore.getState().setInspectorOpen(false)}>
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="dock-body stg" style={{ "--i": 1 } as CSSProperties}>
          {contentMounted &&
            (inspectorTab === "overview" ? (
              selectedEntry ? (
                <StepDetail key={selectedEntry.id} entry={selectedEntry} cwd={cwd} />
              ) : (
                <SessionOverview />
              )
            ) : inspectorTab === "files" ? (
              <FilesSidebarPanel cwd={cwd} />
            ) : inspectorTab === "git" ? (
              <GitSidebarPanel cwd={cwd} />
            ) : (
              <FleetSidebarPanel />
            ))}
        </div>

        {activeRoom ? <RoomDockFooter meta={activeRoom} /> : <SessionDockFooter />}
      </div>

      {/* 左缘宽度拖拽手柄: 仅展开时可用 */}
      {open && (
        <div onMouseDown={onDragStart} className="dock-resize group" title="拖动调整宽度">
          <div
            className={`absolute inset-y-4 left-1/2 w-[3px] -translate-x-1/2 rounded-full transition-colors duration-fast ${
              dragging ? "bg-fg-3" : "bg-transparent group-hover:bg-line-2"
            }`}
          />
        </div>
      )}
    </aside>
  );
}
