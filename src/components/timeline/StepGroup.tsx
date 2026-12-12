import { memo, useEffect, useState } from "react";
import {
  Bot, Check, ChevronDown, FilePenLine, FilePlus2, FileText, HelpCircle, ListTodo, Radar, Terminal, Wrench, X,
} from "lucide-react";
import type { ChatEntry } from "../../store/session";
import { useFleetStore } from "../../store/fleet";
import { useBridgeStore } from "../../store/bridge";
import { useUiStore } from "../../store/ui";
import { isBridgeSubagentToolName } from "../../lib/bridge";
import { BridgeCallCard } from "../bridge/BridgeCallCard";
import {
  SUBAGENT_TOOLS, extractAgentFromArgs, extractResultText, extractSubagentDetails,
  formatDuration, groupStats, stepDiffStat, stepDuration, summarizeStep,
} from "../../lib/timeline";

const TOOL_ICONS: Record<string, typeof Wrench> = {
  bash: Terminal,
  write: FilePlus2,
  edit: FilePenLine,
  read: FileText,
  subagent: Bot,
  subagent_wait: Bot,
  kitsune_list_agents: Radar,
  kitsune_spawn_agent: Bot,
  kitsune_send_agent_message: Bot,
  kitsune_inspect_agent: Radar,
  kitsune_stop_agent: Bot,
  TodoWrite: ListTodo,
  todo_write: ListTodo,
  update_plan: ListTodo,
  TaskCreate: ListTodo,
  TaskUpdate: ListTodo,
  AskUserQuestion: HelpCircle,
};

function resolveToolIcon(toolName?: string): typeof Wrench {
  if (!toolName) return Wrench;
  if (TOOL_ICONS[toolName]) return TOOL_ICONS[toolName];
  const low = toolName.toLowerCase();
  if (
    low.endsWith("kitsune_spawn_agent") ||
    low.endsWith("kitsune_send_agent_message") ||
    low.endsWith("kitsune_stop_agent")
  ) {
    return Bot;
  }
  if (low.endsWith("kitsune_list_agents") || low.endsWith("kitsune_inspect_agent")) {
    return Radar;
  }
  return Wrench;
}

interface StepGroupProps {
  entries: ChatEntry[];
  selectedId: string | null;
  /** 「在时间线定位」信号 (递增): 本组含目标步骤时强制展开, 否则折叠组里找不到行 */
  revealSeq: number;
  /** 覆盖步骤点击的默认行为 (缺省走全局 ui.openStep); 舰队子会话等非当前会话上下文传入 */
  onStepClick?: (entry: ChatEntry) => void;
}

/**
 * 连续工具调用聚合的步骤组: 头是一条安静行 (状态 + 执行 N 步 + 工具分布 + 失败数 + 总耗时 + 箭头),
 * 不套卡片; 展开后是浅底块 (index.css .steps-head / .steps-list)。
 * 含失败或运行中的组默认展开 (失败必须浮出来), 其余默认折叠; 用户手动开合后由本地 state 记忆。
 * 展开后一步一行。
 */
export const StepGroup = memo(function StepGroup({ entries, selectedId, revealSeq, onStepClick }: StepGroupProps) {
  const stats = groupStats(entries);
  // 只汇总工具实际返回的补丁。write 的内容长度不能代表覆盖文件时的净增行数。
  let added = 0;
  let deleted = 0;
  const paths = new Set<string>();
  for (const entry of entries) {
    if (entry.status !== "done" || !["edit", "write"].includes(entry.toolName ?? "")) continue;
    const args = entry.args as { path?: unknown; file_path?: unknown } | null;
    const path = args?.path ?? args?.file_path;
    if (typeof path === "string" && path) paths.add(path);
    if (entry.toolName === "edit") {
      const diff = stepDiffStat(entry);
      added += diff?.add ?? 0;
      deleted += diff?.del ?? 0;
    }
  }
  const [open, setOpen] = useState(stats.errors > 0 || stats.running);

  useEffect(() => {
    if (revealSeq > 0 && selectedId && entries.some((e) => e.id === selectedId)) setOpen(true);
  }, [revealSeq, selectedId, entries]);

  const toolText = stats.tools
    .map(([name, count]) => (count > 1 ? `${name} ×${count}` : name))
    .join(" · ");

  const callIdsByToolCallId = useBridgeStore((s) => s.callIdsByToolCallId);
  const callsById = useBridgeStore((s) => s.callsById);
  const matchedBridgeCalls = entries.flatMap((entry) => {
    if (!isBridgeSubagentToolName(entry.toolName)) return [];
    const tid = entry.toolCallId ?? entry.id;
    const ids = callIdsByToolCallId[tid] ?? [];
    return ids
      .map((id) => callsById[id])
      .filter((c): c is NonNullable<typeof c> => Boolean(c));
  });

  return (
    <div className="space-y-2">
      <section className={`steps${open ? " open" : ""}${stats.errors ? " has-err" : ""}`}>
        <button
          type="button"
          className="steps-head"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
        >
          <span className="steps-status" aria-hidden>
            {stats.running ? (
              <span className="live-dot" />
            ) : stats.errors > 0 ? (
              <X className="h-3 w-3" />
            ) : (
              <Check className="h-3 w-3" />
            )}
          </span>
          <span className="steps-title">
            {stats.running ? "执行中" : "执行"} {entries.length} 步
          </span>
          <span className="steps-tools" title={toolText}>{toolText}</span>
          {!stats.running && paths.size > 0 && (
            <span className="shrink-0 text-label" title={Array.from(paths).join("\n")}>
              修改 {paths.size} 个文件
              {added + deleted > 0 && <span title="编辑步骤累计增删行数"> · +{added} −{deleted}</span>}
            </span>
          )}
          {stats.errors > 0 && <span className="steps-err">{stats.errors} 失败</span>}
          {/* 运行中不写耗时: 组还没跑完, 写部分和只会误导 */}
          {!stats.running && stats.total != null ? (
            <span className="steps-dur">{formatDuration(stats.total)}</span>
          ) : (
            <span className="ml-auto" />
          )}
          <ChevronDown className="chev h-[14px] w-[14px]" />
        </button>
        {open && (
          <ol className="steps-list">
            {entries.map((entry) => (
              <li key={entry.id}>
                <StepRow entry={entry} selected={entry.id === selectedId} onOpen={onStepClick} />
              </li>
            ))}
          </ol>
        )}
      </section>
      {matchedBridgeCalls.map((call) => (
        <BridgeCallCard key={call.callId} call={call} defaultExpanded />
      ))}
    </div>
  );
}, sameGroupProps);

function sameGroupProps(a: StepGroupProps, b: StepGroupProps): boolean {
  if (a.selectedId !== b.selectedId || a.revealSeq !== b.revealSeq) return false;
  if (a.onStepClick !== b.onStepClick) return false;
  if (a.entries === b.entries) return true;
  if (a.entries.length !== b.entries.length) return false;
  for (let i = 0; i < a.entries.length; i++) {
    if (a.entries[i] !== b.entries[i]) return false;
  }
  return true;
}

/** 单步一行。不订阅任何 store: 选中态由父级传入, 联动按钮用 getState 直调;
 *  点击行为由父级 onOpen 覆盖 (缺省调全局 ui.openStep) */
function StepRow({ entry, selected, onOpen }: { entry: ChatEntry; selected: boolean; onOpen?: (entry: ChatEntry) => void }) {
  const Icon = resolveToolIcon(entry.toolName);
  const subagentDetails = entry.result ? extractSubagentDetails(entry.result) : null;
  const isSubagent = SUBAGENT_TOOLS.has(entry.toolName ?? "") || !!subagentDetails;
  const agentName = extractAgentFromArgs(entry.args) || subagentDetails?.agent || entry.toolName || "";
  const resultText = entry.result ? extractResultText(entry.result) : "";
  // subagent 运行中: 摘要换成结果文本最后一行 (partialResult 已由 session 管道累计进 result);
  // 完成后摘要只留 agent 名, 任务描述走 title (行宽有限, 全名悬停可见)
  const progressTail = resultText.split("\n").pop()?.trim() ?? "";
  const summary = isSubagent
    ? entry.status === "running"
      ? progressTail || agentName
      : agentName
    : summarizeStep(entry);
  const subagentCost =
    subagentDetails && subagentDetails.costUsd != null ? subagentDetails.costUsd : null;
  const diff = stepDiffStat(entry);

  return (
    <div className={`step-row${selected ? " sel" : ""}${entry.status === "error" ? " err" : ""}`}>
      <button
        type="button"
        className="step-main"
        data-step-id={entry.id}
        title={isSubagent ? summarizeStep(entry) : summary}
        onClick={() => (onOpen ? onOpen(entry) : useUiStore.getState().openStep(entry.id))}
      >
        <span className="step-status">
          {entry.status === "running" ? (
            <span className="live-dot" aria-hidden />
          ) : entry.status === "error" ? (
            <X className="h-3 w-3" />
          ) : (
            <span className="step-dot" aria-hidden />
          )}
        </span>
        <Icon className="step-icon h-[14px] w-[14px]" />
        <span className="step-name">{entry.toolName}</span>
        <span className="step-sum">{summary}</span>
        <span className="step-extra">
          {isSubagent ? (
            subagentCost != null ? (
              `$${subagentCost.toFixed(2)}`
            ) : null
          ) : (
            diff && (
              <>
                <b className="diff-plus">+{diff.add}</b>
                {diff.del > 0 && <i className="diff-minus">−{diff.del}</i>}
              </>
            )
          )}
        </span>
        <span className="step-dur">{formatDuration(stepDuration(entry))}</span>
      </button>
      {/* subagent 行尾联动: 点开检查器舰队页签; 高频组件不订阅 store, 只触发 */}
      {isSubagent && (
        <button
          type="button"
          className="step-fleet"
          title="在舰队中查看"
          aria-label="在舰队中查看"
          onClick={() => useFleetStore.getState().requestOpenPanel()}
        >
          <Radar className="h-3 w-3" />
        </button>
      )}
    </div>
  );
}
