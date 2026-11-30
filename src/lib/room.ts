// 场景 1 多 Agent 群聊工作台唯一前端契约所有者 (对齐 Rust `src-tauri/src/rooms/types.rs` 与 `orchestrator.rs`)
import type { AgentKind, MessageUsage } from "./agent";
import type { ToolCountSummary } from "./bridge";

export type RoomRoutingMode = "last_or_moderator" | "all_parallel";

export interface RoomRoutingConfig {
  defaultMode: RoomRoutingMode;
  moderatorMemberId: string | null;
  lastTargetMemberId: string | null;
  autoRelay: boolean;
  maxHops: number;
}

export interface RoomMember {
  memberId: string;
  agentKind: AgentKind;
  alias: string;
  provider?: string | null;
  model: string | null;
  thinkingLevel: string | null;
  permissionMode: string | null;
  persona: string;
  muted: boolean;
  nativeSessionPath: string | null;
  nativeRemoteSessionId: string | null;
  workerSessionId: string;
}

export interface RoomMeta {
  version: number;
  roomId: string;
  title: string;
  cwd: string;
  createdAt: number;
  updatedAt: number;
  routing: RoomRoutingConfig;
  members: RoomMember[];
}

export interface RoomMemberBadge {
  memberId: string;
  agentKind: AgentKind;
  alias: string;
  muted: boolean;
}

export interface RoomSummary {
  roomId: string;
  title: string;
  cwd: string;
  updatedAt: number;
  members: RoomMemberBadge[];
  lastPreview: string;
}

export type TranscriptRecord =
  | {
      type: "user_message";
      seq: number;
      ts: number;
      text: string;
      mentions: string[];
    }
  | {
      type: "agent_message";
      seq: number;
      ts: number;
      memberId: string;
      alias: string;
      agentKind: AgentKind;
      workerSessionId: string;
      replyToSeq: number;
      hop: number;
      readOnly: boolean;
      text: string;
      toolSummary: ToolCountSummary[];
      usage: MessageUsage | null;
      durationMs: number;
      status: string;
      error: string | null;
    }
  | {
      type: "system_notice";
      seq: number;
      ts: number;
      text: string;
    }
  | {
      type: "member_delivery";
      seq: number;
      ts: number;
      memberId: string;
      upToSeq: number;
      triggerSeq: number;
    };

export interface MemberTurnLiveState {
  memberId: string;
  alias: string;
  agentKind: AgentKind;
  workerSessionId: string;
  state: "running" | "done" | "error" | "cancelled";
  readOnly: boolean;
  replyToSeq: number;
  hop: number;
  startedAt: number;
}

export interface RelaySuggestion {
  roomId: string;
  fromMemberId: string;
  fromAlias: string;
  targetMemberIds: string[];
  targetAliases: string[];
  triggerSeq: number;
  hop: number;
  promptPreview: string;
}

export type RoomEvent =
  | { type: "room_record_appended"; roomId: string; record: TranscriptRecord }
  | { type: "room_meta_updated"; roomId: string; meta: RoomMeta }
  | {
      type: "member_turn_state";
      roomId: string;
      memberId: string;
      alias: string;
      agentKind: AgentKind;
      workerSessionId: string;
      state: "running" | "done" | "error" | "cancelled";
      readOnly: boolean;
      replyToSeq: number;
      hop: number;
    }
  | {
      type: "relay_suggested";
      roomId: string;
      fromMemberId: string;
      fromAlias: string;
      targetMemberIds: string[];
      targetAliases: string[];
      triggerSeq: number;
      hop: number;
      promptPreview: string;
    };

export interface CreateRoomMemberInput {
  agentKind: AgentKind;
  alias: string;
  provider?: string | null;
  model?: string | null;
  thinkingLevel?: string | null;
  permissionMode?: string | null;
  persona?: string;
}

/** 格式化群成员模型短标签（用于芯片角标与提示） */
export function formatShortModelLabel(model?: string | null): string {
  if (!model) return "";
  const trimmed = model.trim();
  if (!trimmed) return "";
  const seg = trimmed.split("/").pop() ?? trimmed;
  return seg;
}

export interface MemberCostBreakdown {
  memberId: string;
  alias: string;
  agentKind: AgentKind;
  input: number;
  output: number;
  cost: number | null;
  turns: number;
}

/** 汇总群聊各成员真实累计用量与花费（缺失费用时保留 null，诚实不编造） */
export function computeRoomCostSummary(
  records: TranscriptRecord[],
  members: RoomMember[],
): { totalCost: number | null; totalTokens: number; byMember: MemberCostBreakdown[] } {
  const map = new Map<string, MemberCostBreakdown>();
  for (const m of members) {
    map.set(m.memberId, {
      memberId: m.memberId,
      alias: m.alias,
      agentKind: m.agentKind,
      input: 0,
      output: 0,
      cost: null,
      turns: 0,
    });
  }
  let totalCost: number | null = null;
  let totalTokens = 0;
  for (const r of records) {
    if (r.type !== "agent_message") continue;
    const entry = map.get(r.memberId) ?? {
      memberId: r.memberId,
      alias: r.alias,
      agentKind: r.agentKind,
      input: 0,
      output: 0,
      cost: null,
      turns: 0,
    };
    entry.turns += 1;
    if (r.usage) {
      entry.input += r.usage.input || 0;
      entry.output += r.usage.output || 0;
      totalTokens += (r.usage.input || 0) + (r.usage.output || 0);
      if (r.usage.cost != null && r.usage.cost > 0) {
        entry.cost = (entry.cost ?? 0) + r.usage.cost;
        totalCost = (totalCost ?? 0) + r.usage.cost;
      }
    }
    map.set(r.memberId, entry);
  }
  return { totalCost, totalTokens, byMember: [...map.values()] };
}

/** 计算当前房间在未显式 @ 时的默认路由文案 */
export function describeDefaultRoomRoute(meta: RoomMeta): string {
  const activeMembers = meta.members.filter((m) => !m.muted);
  if (activeMembers.length === 0) return "所有成员均已静音";
  if (meta.routing.defaultMode === "all_parallel") {
    return `全员并行 (${activeMembers.length} 人 · 强制只读)`;
  }
  const target =
    activeMembers.find((m) => m.memberId === meta.routing.lastTargetMemberId) ??
    activeMembers.find((m) => m.memberId === meta.routing.moderatorMemberId) ??
    activeMembers[0];
  return target ? `@${target.alias}` : "无可用成员";
}
