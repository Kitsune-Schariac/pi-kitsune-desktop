import { useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  FileCode2,
  GitBranch,
  GitMerge,
  Loader2,
  Trash2,
} from "lucide-react";
import type { SubagentRecord, WorktreeDiffReport } from "../../lib/bridge";
import { useBridgeStore } from "../../store/bridge";
import { useSessionStore } from "../../store/session";
import { DiffView } from "../DiffView";

/**
 * 复用组件：在主时间线卡片与右侧「代理」面板共同呈现 Worktree 分支状态、Diff 审阅、安全合并与清理。
 */
export function WorktreeControls({
  subagent,
  compact = false,
}: {
  subagent: SubagentRecord;
  compact?: boolean;
}) {
  const loadDiff = useBridgeStore((s) => s.loadSubagentWorktreeDiff);
  const mergeWt = useBridgeStore((s) => s.mergeSubagentWorktree);
  const cleanupWt = useBridgeStore((s) => s.cleanupSubagentWorktree);
  const notify = useSessionStore((s) => s.notify);

  const [diffOpen, setDiffOpen] = useState(false);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffReport, setDiffReport] = useState<WorktreeDiffReport | null>(null);
  const [diffError, setDiffError] = useState<string | null>(null);

  const [merging, setMerging] = useState(false);
  const [conflictFiles, setConflictFiles] = useState<string[] | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  const [cleaning, setCleaning] = useState(false);
  const [confirmForceClean, setConfirmForceClean] = useState(false);

  if (subagent.mode !== "worktree" || !subagent.branch) {
    return null;
  }

  const isActive = subagent.status === "running" || subagent.status === "waiting_approval";

  const refreshDiff = async () => {
    setDiffLoading(true);
    setDiffError(null);
    try {
      const report = await loadDiff(subagent.subagentId);
      setDiffReport(report);
    } catch (e) {
      setDiffError(String(e));
    } finally {
      setDiffLoading(false);
    }
  };

  const handleToggleDiff = async () => {
    const next = !diffOpen;
    setDiffOpen(next);
    if (next) {
      await refreshDiff();
    }
  };

  const handleMerge = async () => {
    setMerging(true);
    setActionError(null);
    setConflictFiles(null);
    try {
      const res = await mergeWt(subagent.subagentId, { cleanupAfterMerge: false });
      if (res.conflicted) {
        setConflictFiles(res.conflictFiles);
        setActionError(res.message);
        notify(res.message, "error");
      } else {
        notify(res.message, "info");
        if (diffOpen) {
          await refreshDiff();
        }
      }
    } catch (e) {
      setActionError(String(e));
    } finally {
      setMerging(false);
    }
  };

  const handleCleanup = async (force = false) => {
    setCleaning(true);
    setActionError(null);
    try {
      const res = await cleanupWt(subagent.subagentId, force);
      setConfirmForceClean(false);
      notify(res.message, "info");
    } catch (e) {
      const msg = String(e);
      if (!force && (msg.includes("未合并") || msg.includes("强制清理"))) {
        setConfirmForceClean(true);
      } else {
        setActionError(msg);
      }
    } finally {
      setCleaning(false);
    }
  };

  return (
    <div
      className={`space-y-2 rounded-md border border-line bg-well/50 ${
        compact ? "p-2.5" : "p-3"
      }`}
    >
      <div className="flex flex-wrap items-center gap-2 text-meta">
        <span className="inline-flex items-center gap-1 font-mono font-medium text-fg-2">
          <GitBranch className="h-3.5 w-3.5 text-accent" />
          {subagent.branch}
        </span>
        {subagent.worktreeMerged && (
          <span className="inline-flex items-center gap-1 rounded bg-[color-mix(in_srgb,var(--ok)_14%,transparent)] px-1.5 py-0.5 text-ok">
            <CheckCircle2 className="h-3 w-3" />
            已合并
          </span>
        )}
        {subagent.worktreeCleaned && (
          <span className="rounded bg-fg/[0.06] px-1.5 py-0.5 text-fg-4">已清理</span>
        )}
      </div>

      {!isActive && (
        <div className="flex flex-wrap items-center gap-1.5">
          {!subagent.worktreeCleaned && (
            <button
              type="button"
              onClick={() => void handleToggleDiff()}
              disabled={diffLoading}
              className="inline-flex h-6 items-center gap-1 rounded border border-line bg-card px-2 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg disabled:opacity-50"
            >
              {diffLoading ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : (
                <FileCode2 className="h-3 w-3" />
              )}
              {diffOpen ? "收起 Diff" : "审阅 Diff"}
            </button>
          )}

          {!subagent.worktreeCleaned && !subagent.worktreeMerged && (
            <button
              type="button"
              onClick={() => void handleMerge()}
              disabled={merging}
              className="inline-flex h-6 items-center gap-1 rounded bg-accent px-2 text-meta font-medium text-on-accent transition-opacity duration-fast ease-out hover:opacity-90 disabled:opacity-50"
            >
              {merging ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : (
                <GitMerge className="h-3 w-3" />
              )}
              合并到当前分支
            </button>
          )}

          {!subagent.worktreeCleaned && (
            <button
              type="button"
              onClick={() => void handleCleanup(false)}
              disabled={cleaning}
              className="inline-flex h-6 items-center gap-1 rounded border border-line bg-card px-2 text-meta text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-err disabled:opacity-50"
              title="移除 Worktree 目录并清理分支"
            >
              {cleaning ? (
                <Loader2 className="h-3 w-3 animate-spin" />
              ) : (
                <Trash2 className="h-3 w-3" />
              )}
              清理 Worktree
            </button>
          )}
        </div>
      )}

      {confirmForceClean && !subagent.worktreeCleaned && (
        <div className="flex flex-wrap items-center justify-between gap-2 rounded border border-warn/40 bg-[color-mix(in_srgb,var(--warn)_10%,transparent)] px-2.5 py-1.5 text-meta text-warn">
          <span>该分支含未合并改动或提交，确认丢弃并强制清理吗？</span>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => setConfirmForceClean(false)}
              className="rounded px-2 py-0.5 text-fg-3 hover:bg-hover hover:text-fg"
            >
              取消
            </button>
            <button
              type="button"
              disabled={cleaning}
              onClick={() => void handleCleanup(true)}
              className="rounded bg-err px-2 py-0.5 font-medium text-white hover:opacity-90 disabled:opacity-50"
            >
              强制清理
            </button>
          </div>
        </div>
      )}

      {actionError && (
        <div className="space-y-1 rounded bg-[color-mix(in_srgb,var(--err)_8%,transparent)] px-2.5 py-2 text-meta text-err">
          <div className="flex items-start gap-1.5">
            <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
            <span className="break-words">{actionError}</span>
          </div>
          {conflictFiles && conflictFiles.length > 0 && (
            <ul className="list-disc pl-5 font-mono text-fg-2">
              {conflictFiles.map((f) => (
                <li key={f}>{f}</li>
              ))}
            </ul>
          )}
        </div>
      )}

      {diffOpen && (
        <div className="space-y-2 border-t border-line pt-2">
          {diffError ? (
            <div className="text-meta text-err">{diffError}</div>
          ) : diffReport ? (
            <>
              <div className="flex flex-wrap items-center gap-2 text-meta text-fg-3">
                <span>变更文件: {diffReport.changedFiles.length} 个</span>
                {diffReport.hasUncommittedChanges && (
                  <span className="rounded bg-warn/15 px-1.5 py-0.5 text-warn">
                    含未提交工作区变更 ({diffReport.dirtyFiles.length})
                  </span>
                )}
              </div>
              {diffReport.patch.trim() ? (
                <div className="max-h-72 overflow-y-auto rounded border border-line bg-card">
                  <DiffView patch={diffReport.patch} cwd={diffReport.worktreePath} />
                </div>
              ) : (
                <div className="text-meta text-fg-4">当前分支相对于基线暂无代码改动。</div>
              )}
            </>
          ) : null}
        </div>
      )}
    </div>
  );
}
