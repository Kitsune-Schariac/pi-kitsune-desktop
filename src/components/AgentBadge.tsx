import { AGENT_META, normalizeAgentKind, type AgentKind } from "../lib/agent";

/**
 * 紧凑 Agent 徽标 (PI / CC / AGY / CDX): 用于侧栏会话行、空状态最近列表与会话顶栏。
 * 四种后端统一中性灰: 彩色只留给强调色与语义色, 后端靠字样区分, 不再靠橙 / 粉 / 绿。
 */
export function AgentBadge({
  kind,
  size = "sm",
  className = "",
}: {
  kind?: AgentKind | string | null;
  size?: "sm" | "md";
  className?: string;
}) {
  const k = normalizeAgentKind(kind);
  const meta = AGENT_META[k];
  const sizing = size === "md" ? "h-5 px-2" : "h-[18px] px-1";
  return (
    <span
      className={`inline-flex shrink-0 items-center justify-center rounded bg-fg/[0.06] text-meta font-semibold leading-none text-fg-3 ${sizing} ${className}`}
      title={meta.label}
    >
      {meta.badge}
    </span>
  );
}
