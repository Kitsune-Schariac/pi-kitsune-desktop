// 跨 Agent 召唤 / 桥接与进程预算统一前端契约（对应 Rust `runtime/invoker.rs`、`runtime/pool.rs`、`lib.rs`）
import {
  AGENT_META,
  type AgentKind,
  type MessageUsage,
  type PermissionRequest,
  type UserPromptRequest,
} from "./agent";

export type BridgeAccessMode = "read_only" | "read_write";
export type BridgeCallKind = "summon" | "bridge";
export type BridgeCallStatus = "running" | "ok" | "error" | "timeout" | "cancelled";

export interface ToolCountSummary {
  name: string;
  count: number;
}

export interface RuntimeBudget {
  activeCount: number;
  maxCount: number;
  idleWorkerCount: number;
}

export type WriteLeaseHolder =
  | { kind: "user_primary"; sessionId: string; label: string }
  | {
      kind: "bridge_execute";
      ownerSessionId: string;
      callId: string;
      targetSessionId: string;
      label: string;
    }
  | {
      kind: "room_single_write";
      roomId: string;
      memberId: string;
      workerSessionId: string;
      label: string;
    };

export interface WriteLeaseSnapshot {
  normCwd: string;
  cwd: string;
  holder: WriteLeaseHolder;
  acquiredAt: number;
}

export type DelegatedInteractionEvent =
  | { type: "permission_request"; request: PermissionRequest }
  | { type: "user_prompt"; request: UserPromptRequest }
  | { type: "resolved"; targetSessionId: string; requestId: string };

/** 轻量规范化路径供前端与 Rust `LeaseSnapshot.normCwd` 对比（兼容 Windows 大小写与斜杠） */
export function normalizeCwdForCompare(cwd?: string | null): string {
  if (!cwd) return "";
  let s = cwd.trim().replace(/\\/g, "/");
  while (s.length > 1 && s.endsWith("/")) {
    if (s.length === 3 && s[1] === ":") break;
    s = s.slice(0, -1);
  }
  return /^[a-zA-Z]:/.test(s) ? s.toLowerCase() : s;
}

export interface BridgePartnerConfig {
  enabled: boolean;
  defaultModel: string | null;
  roleDescription: string;
}

export interface BridgeConfig {
  enabled: boolean;
  allowExecute: boolean;
  maxDepth: number;
  maxCallsPerTurn: number;
  maxConcurrentTargets: number;
  defaultTimeoutSec: number;
  defaultInactivityTimeoutSec: number;
  maxAutoWakeTurns: number;
  allowAgentWorktreeMerge: boolean;
  claudeWorkerMaxBudgetUsd: number;
  partners: Record<string, BridgePartnerConfig>;
}

export type SubagentMode = "read_only" | "worktree" | "shared_write";

export type SubagentStatus =
  | "running"
  | "idle"
  | "waiting_approval"
  | "completed"
  | "failed"
  | "cancelled"
  | "timed_out"
  | "interrupted";

export interface SubagentRecord {
  subagentId: string;
  ownerSessionId: string;
  callerKind: AgentKind;
  target: AgentKind;
  role: string | null;
  mode: SubagentMode;
  status: SubagentStatus;
  cwd: string;
  workerSessionId: string | null;
  remoteSessionId: string | null;
  nativeSessionPath: string | null;
  repoRoot: string | null;
  baseCommit: string | null;
  branch: string | null;
  worktreePath: string | null;
  worktreeMerged: boolean;
  worktreeCleaned: boolean;
  outputPath: string | null;
  latestOutput: string;
  recentTools: ToolCountSummary[];
  totalUsage: MessageUsage | null;
  lastDurationMs: number | null;
  turnCount: number;
  lastError: string | null;
  pendingApproval: boolean;
  createdAtMs: number;
  updatedAtMs: number;
}

export interface SubagentEventItem {
  ts: number;
  eventType: string;
  status: SubagentStatus;
  turnCount: number;
  message?: string | null;
  error?: string | null;
}

export interface SubagentDetail {
  subagent: SubagentRecord;
  events: SubagentEventItem[];
  fullOutput: string;
}

export interface SubagentEventPayload {
  type: "created" | "updated" | "status_changed" | "turn_finished" | "stopped";
  subagent: SubagentRecord;
}

export interface WakeupStateSnapshot {
  ownerSessionId: string;
  autoWakeEnabled: boolean;
  userDisabled: boolean;
  pausedByAbort: boolean;
  circuitBroken: boolean;
  consecutiveAutoWakes: number;
  maxAutoWakeTurns: number;
  pendingInboxCount: number;
  parentTurnBusy: boolean;
}

export interface WorktreeDiffFile {
  path: string;
  status: string;
}

export interface WorktreeDiffReport {
  subagentId: string;
  repoRoot: string;
  worktreePath: string;
  branch: string;
  baseCommit: string;
  currentHead: string;
  changedFiles: WorktreeDiffFile[];
  patch: string;
  hasUncommittedChanges: boolean;
  dirtyFiles: string[];
  merged: boolean;
  cleaned: boolean;
}

export interface WorktreeMergeResult {
  subagentId: string;
  repoRoot: string;
  branch: string;
  targetBranch: string;
  mergedCommit: string;
  conflicted: boolean;
  conflictFiles: string[];
  worktreeCleaned?: boolean;
  cleanupWarning?: string;
  message: string;
}

export interface WorktreeCleanupResult {
  subagentId: string;
  branch: string;
  worktreePath: string;
  branchDeleted: boolean;
  removed: boolean;
  message: string;
}

export interface BridgeHistoryRecord {
  callId: string;
  kind: BridgeCallKind;
  ownerSessionId: string;
  workerSessionId: string;
  callerKind: AgentKind;
  targetKind: AgentKind;
  mode: BridgeAccessMode;
  toolCallId?: string | null;
  prompt: string;
  promptPreview: string;
  reply: string;
  truncated: boolean;
  toolSummary: ToolCountSummary[];
  usage: MessageUsage | null;
  durationMs: number;
  status: Exclude<BridgeCallStatus, "running">;
  error?: string | null;
  startedAt: number;
  finishedAt: number;
}

/** 识别各后端（Pi / Codex / Claude MCP / Agy ACP）的 Kitsune 异步子代理与历史桥接调用工具名 */
export function isBridgeSubagentToolName(name?: string | null): boolean {
  if (!name) return false;
  const low = name.toLowerCase();
  return (
    low === "kitsune_spawn_agent" ||
    low.endsWith("kitsune_spawn_agent") ||
    low === "kitsune_send_agent_message" ||
    low.endsWith("kitsune_send_agent_message") ||
    low === "kitsune_ask_agents" ||
    low.endsWith("kitsune_ask_agents")
  );
}

/** 向后兼容导出别名 */
export const isBridgeAskToolName = isBridgeSubagentToolName;

export interface BridgeCallRecord {
  callId: string;
  kind: BridgeCallKind;
  ownerSessionId: string;
  workerSessionId: string;
  callerKind: AgentKind;
  targetKind: AgentKind;
  mode: BridgeAccessMode;
  toolCallId?: string | null;
  promptPreview: string;
  startedAt: number;
  finishedAt?: number | null;
  status: BridgeCallStatus;
  reply: string;
  truncated: boolean;
  toolSummary: ToolCountSummary[];
  usage: MessageUsage | null;
  durationMs: number | null;
  error: string | null;
  /** 显式召唤场景：用户已点击「将结论发给主 Agent」 */
  adopted?: boolean;
  /** 显式召唤场景：用户已点击「忽略」 */
  dismissed?: boolean;
}

export type BridgeEvent =
  | {
      type: "call_started";
      callId: string;
      kind: BridgeCallKind;
      ownerSessionId: string;
      workerSessionId: string;
      callerKind: AgentKind;
      targetKind: AgentKind;
      mode: BridgeAccessMode;
      toolCallId?: string | null;
      promptPreview: string;
      startedAt: number;
    }
  | {
      type: "call_finished";
      callId: string;
      kind: BridgeCallKind;
      ownerSessionId: string;
      workerSessionId: string;
      targetKind: AgentKind;
      status: Exclude<BridgeCallStatus, "running">;
      reply: string;
      truncated: boolean;
      toolSummary: ToolCountSummary[];
      usage: MessageUsage | null;
      durationMs: number;
      error?: string | null;
    };

export function formatBridgeDuration(ms: number | null | undefined): string {
  if (ms == null || ms < 0) return "—";
  if (ms < 1000) return `${Math.max(1, Math.round(ms))}ms`;
  const sec = Math.floor(ms / 1000);
  if (sec < 60) return `${sec}s`;
  const m = Math.floor(sec / 60);
  const rs = sec % 60;
  return `${m}m ${rs}s`;
}

export function formatBridgeTokens(usage: MessageUsage | null | undefined): string | null {
  if (!usage) return null;
  const total = (usage.input || 0) + (usage.output || 0) + (usage.cacheRead || 0);
  if (total <= 0) return null;
  const fmt = (n: number) => (n >= 1000 ? `${(n / 1000).toFixed(1)}k` : `${n}`);
  return `${fmt(usage.input)}↑ ${fmt(usage.output)}↓`;
}

export function formatBridgeCost(cost: number | null | undefined): string | null {
  if (cost == null || Number.isNaN(cost) || cost <= 0) return null;
  return cost < 0.01 ? `$${cost.toFixed(4)}` : `$${cost.toFixed(2)}`;
}

/** 将伙伴的只读第二意见包装为结构化参考文本，注入主会话（由用户主动点击触发） */
export function formatSummonAdoptionPrompt(call: BridgeCallRecord): string {
  const label = AGENT_META[call.targetKind]?.label ?? call.targetKind;
  return [
    `[来自 ${label} 的只读审查意见（供参考）]`,
    `问题摘要：${call.promptPreview}`,
    "",
    call.reply.trim(),
    "",
    "请结合以上外部意见评估是否需要调整当前方案，如有分歧请明确说明理由。",
  ].join("\n");
}
