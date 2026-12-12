import { useSessionStore } from "../../store/session";
import { useBridgeStore } from "../../store/bridge";
import { AgentBadge } from "../AgentBadge";
import { useGitStore } from "../../store/git";
import { useUiStore } from "../../store/ui";
import { FolderTree, GitBranch } from "lucide-react";
import { DockFace } from "./Inspector";

/** 路径最后一段 (项目名展示用): 兼容 Windows 反斜杠 */
function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

/** 标题优先展示会话名，完整路径保留在悬停提示中。 */
export function StageHead() {
  const active = useSessionStore((s) =>
    s.activeSessionId ? s.sessions[s.activeSessionId] : null,
  );
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const wakeupState = useBridgeStore((s) =>
    activeSessionId ? (s.wakeupByOwner[activeSessionId] ?? null) : null,
  );

  const changes = useGitStore((s) => active ? s.statusByCwd[active.cwd]?.files.length : undefined);
  const showTab = (tab: "files" | "git") => {
    const ui = useUiStore.getState();
    ui.setInspectorTab(tab);
    ui.setInspectorOpen(true, { focus: true });
  };
  if (!active) return null;

  // 「需处理」= 原来会话头出现「继续运行」按钮的时候: 自动唤醒熔断, 或中止后有待处理的子代理通知
  const needsAttention = Boolean(
    wakeupState &&
      (wakeupState.circuitBroken || (wakeupState.pausedByAbort && wakeupState.pendingInboxCount > 0)),
  );
  const dir = baseName(active.cwd);
  const title = active.sessionName || active.entries.find((e) => e.role === "user")?.text?.split("\n")[0] || "新会话";

  return (
    <header className="stage-head top-row" data-tauri-drag-region="deep">
      <AgentBadge kind={active.agentKind} size="md" />
      <h1 className="top-title" title={`${title} · ${active.cwd}`}>
        {title}
      </h1>
      <span className="top-path" data-path title={active.cwd}>
        {dir}
      </span>
      <div className="stage-tools">
        <button title="项目文件" onClick={() => showTab("files")}><FolderTree size={16} />文件</button>
        {!!changes && <button title="查看工作区变更" onClick={() => showTab("git")}><GitBranch size={16} />变更 {changes}</button>}
      </div>
      <DockFace status={needsAttention || active.permissionRequests.length || active.promptRequests.length
        ? "attention" : active.isStreaming ? "running" : "idle"} />
    </header>
  );
}
