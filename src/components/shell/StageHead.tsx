import { useSessionStore } from "../../store/session";
import { useBridgeStore } from "../../store/bridge";
import { AgentBadge } from "../AgentBadge";
import { DockFace } from "./Inspector";

/** 路径最后一段 (项目名展示用): 兼容 Windows 反斜杠 */
function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

/**
 * 单聊顶行 (原标题栏并入这里): Agent 标识 + 目录名 + 完整路径 + 右上角收纳入口。
 * 会话名不上顶行 (侧栏选中行能看到, 悬停目录名也提示); 运行中 / 需处理由入口显示,
 * 桥接、自动唤醒、停止子代理、关闭会话、写租约都收进卡片 (shell/DockFooter)。
 * 整行可拖动窗口 (deep), 按钮自动排除; 右侧 140px 留给窗口三键。
 */
export function StageHead() {
  const active = useSessionStore((s) =>
    s.activeSessionId ? s.sessions[s.activeSessionId] : null,
  );
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const wakeupState = useBridgeStore((s) =>
    activeSessionId ? (s.wakeupByOwner[activeSessionId] ?? null) : null,
  );

  if (!active) return null;

  // 「需处理」= 原来会话头出现「继续运行」按钮的时候: 自动唤醒熔断, 或中止后有待处理的子代理通知
  const needsAttention = Boolean(
    wakeupState &&
      (wakeupState.circuitBroken || (wakeupState.pausedByAbort && wakeupState.pendingInboxCount > 0)),
  );
  const dir = baseName(active.cwd);

  return (
    <header className="stage-head top-row" data-tauri-drag-region="deep">
      <AgentBadge kind={active.agentKind} size="md" />
      <h1 className="top-title" title={`${active.sessionName || dir} · ${active.cwd}`}>
        {dir}
      </h1>
      <span className="top-path" data-path title={active.cwd}>
        {active.cwd}
      </span>
      <DockFace status={active.isStreaming ? "running" : needsAttention ? "attention" : "idle"} />
    </header>
  );
}
