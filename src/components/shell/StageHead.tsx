import { useEffect, useMemo, useState } from "react";
import { Folder, Lock, MoreHorizontal, Network, PanelRight, X } from "lucide-react";
import { normalizeCwdForCompare } from "../../lib/bridge";
import { useSessionStore } from "../../store/session";
import { useBridgeStore } from "../../store/bridge";
import { useUiStore } from "../../store/ui";
import { Badge } from "../ui";
import { AgentBadge } from "../AgentBadge";

/** 路径最后一段 (项目名展示用): 兼容 Windows 反斜杠 */
function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

/**
 * 主区列头: 会话标题 + 项目 (cwd 悬停) + 运行中徽标 +
 * 检查器开关 + 「更多」菜单 (关闭会话)。错误条由 App 渲染在它下方;
 * 队列指示已迁入输入卡上沿 (QueueIndicator)。
 */
export function StageHead() {
  const active = useSessionStore((s) =>
    s.activeSessionId ? s.sessions[s.activeSessionId] : null,
  );
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const stopSession = useSessionStore((s) => s.stopSession);
  const notify = useSessionStore((s) => s.notify);
  const sessionBridgeMap = useBridgeStore((s) => s.sessionBridgeEnabled);
  const bridgeConfig = useBridgeStore((s) => s.config);
  const writeLeases = useBridgeStore((s) => s.writeLeases);
  const setSessionBridgeEnabled = useBridgeStore((s) => s.setSessionBridgeEnabled);
  const inspectorOpen = useUiStore((s) => s.inspectorOpen);
  const setInspectorOpen = useUiStore((s) => s.setInspectorOpen);
  const [menuOpen, setMenuOpen] = useState(false);

  const activeWriteLease = useMemo(() => {
    const key = normalizeCwdForCompare(active?.cwd);
    if (!key) return null;
    return writeLeases.find((l) => normalizeCwdForCompare(l.cwd) === key || l.normCwd === key) ?? null;
  }, [active?.cwd, writeLeases]);

  const bridgeOn = activeSessionId
    ? sessionBridgeMap[activeSessionId] ?? bridgeConfig?.enabled ?? false
    : false;
  const timingHint = active?.agentKind === "pi" ? "下轮生效" : "新会话生效";

  const toggleBridge = async () => {
    if (!activeSessionId || !active) return;
    const next = !bridgeOn;
    try {
      const res = await setSessionBridgeEnabled(activeSessionId, next);
      notify(
        res.effectiveTiming === "next_turn"
          ? `跨 Agent 桥接已${res.enabled ? "开启" : "关闭"}（下轮立即生效）`
          : `跨 Agent 桥接状态已标记为${res.enabled ? "开启" : "关闭"}（${active.agentKind.toUpperCase()} 需在新建会话时生效；可在「设置 → 跨 Agent 协作」调整全局默认）`,
        "info",
      );
    } catch (e) {
      notify(`切换桥接状态失败: ${String(e)}`, "error");
    }
  };

  // Esc 关闭「更多」菜单 (与其它弹层一致的手感)
  useEffect(() => {
    if (!menuOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setMenuOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [menuOpen]);

  if (!active) return null;

  return (
    // 单行列头 (--bar-h): 与会话列表 / 检查器列头同高, 底线贯通。cwd 收进项目名的悬停提示
    <header className="bar gap-3 px-5">
      <AgentBadge kind={active.agentKind} size="md" />
      <h1 className="min-w-0 truncate text-lead font-semibold text-fg">
        {active.sessionName || baseName(active.cwd)}
      </h1>
      <span
        className="flex min-w-0 shrink items-center gap-1 text-label text-fg-3"
        title={active.cwd}
      >
        <Folder className="h-[14px] w-[14px] shrink-0 text-fg-4" />
        <span className="truncate">{baseName(active.cwd)}</span>
      </span>
      {active.isStreaming && (
        <Badge className="gap-2">
          <span className="live-dot" />
          运行中
        </Badge>
      )}
      {activeWriteLease && (
        <Badge
          tone="warn"
          className="gap-1"
          title={`当前目录写租约持有人：${activeWriteLease.holder.label}（同一目录禁止并发写，不同 Git Worktree 可并行）`}
        >
          <Lock className="h-3 w-3" />
          写租约: {activeWriteLease.holder.label}
        </Badge>
      )}

      <div className="ml-auto flex shrink-0 items-center gap-1">
        <button
          type="button"
          onClick={() => void toggleBridge()}
          className={`flex h-7 items-center gap-2 rounded-md border px-2 text-meta transition duration-fast ease-out ${
            bridgeOn
              ? "border-line-2 bg-accent-soft text-fg"
              : "border-transparent text-fg-3 hover:bg-hover hover:text-fg"
          }`}
          title={`跨 Agent 自主桥接：${bridgeOn ? "已开启" : "未开启"}（${timingHint}）`}
          aria-pressed={bridgeOn}
        >
          <Network className="h-[14px] w-[14px] shrink-0" />
          <span>桥接{bridgeOn ? "开" : "关"}</span>
          <span className="hidden text-fg-4 sm:inline">· {timingHint}</span>
        </button>
        <button
          onClick={() => setInspectorOpen(!inspectorOpen)}
          className={`grid h-8 w-8 place-items-center rounded-md transition duration-fast ease-out ${
            inspectorOpen
              ? "bg-card text-fg shadow-[var(--shadow-sm),inset_0_0_0_1px_var(--edge)]"
              : "text-fg-3 hover:bg-hover hover:text-fg"
          }`}
          title={inspectorOpen ? "收起检查器" : "展开检查器"}
          aria-label="检查器"
          aria-pressed={inspectorOpen}
        >
          <PanelRight className="h-4 w-4" />
        </button>
        <div className="relative">
          <button
            onClick={() => setMenuOpen((v) => !v)}
            className="grid h-8 w-8 place-items-center rounded-md text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-fg"
            title="更多"
            aria-label="更多"
            aria-expanded={menuOpen}
          >
            <MoreHorizontal className="h-4 w-4" />
          </button>
          {menuOpen && (
            <>
              {/* 透明遮罩: 点击任意处关闭 */}
              <div className="fixed inset-0 z-40" onClick={() => setMenuOpen(false)} />
              <div className="popover absolute right-0 top-full z-50 mt-1 w-40 p-1 view-in-soft">
                <button
                  onClick={() => {
                    setMenuOpen(false);
                    if (activeSessionId) stopSession(activeSessionId);
                  }}
                  className="flex h-8 w-full items-center gap-2 rounded-md px-3 text-left text-body text-fg-2 transition duration-fast ease-out hover:bg-hover hover:text-fg"
                >
                  <X className="h-[14px] w-[14px]" />
                  关闭会话
                </button>
              </div>
            </>
          )}
        </div>
      </div>
    </header>
  );
}
