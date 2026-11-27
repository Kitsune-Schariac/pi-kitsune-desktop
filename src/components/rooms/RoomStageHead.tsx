// 群聊头部 (RoomStageHead): 房间标题、项目目录、可交互成员芯片栏（运行点/静音/点击调配置/+ 拉人）、
// 累计费用明细弹层、默认路由切换、一键全停与检查器开关。
import { useMemo, useState } from "react";
import {
  Coins,
  Folder,
  Lock,
  MoreHorizontal,
  PanelRight,
  Plus,
  Square,
  Trash2,
  Users,
  Volume2,
  VolumeX,
} from "lucide-react";
import { AGENT_META, type AgentKind } from "../../lib/agent";
import { normalizeCwdForCompare } from "../../lib/bridge";
import { computeRoomCostSummary, type RoomMember, type RoomMeta } from "../../lib/room";
import { useAgentsStore } from "../../store/agents";
import { useBridgeStore } from "../../store/bridge";
import { useRoomsStore } from "../../store/rooms";
import { useUiStore } from "../../store/ui";
import { AgentBadge } from "../AgentBadge";
import { Badge, Button, Input, Select } from "../ui";

function baseName(p: string): string {
  return p.split(/[\\/]/).filter(Boolean).pop() ?? p;
}

export function RoomStageHead({ meta }: { meta: RoomMeta }) {
  const records = useRoomsStore((s) => s.recordsById[meta.roomId] ?? []);
  const liveMap = useRoomsStore((s) => s.liveByRoom[meta.roomId] ?? {});
  const updateRoomMeta = useRoomsStore((s) => s.updateRoomMeta);
  const deleteRoom = useRoomsStore((s) => s.deleteRoom);
  const stopAll = useRoomsStore((s) => s.stopAll);
  const agents = useAgentsStore((s) => s.agents);
  const writeLeases = useBridgeStore((s) => s.writeLeases);
  const inspectorOpen = useUiStore((s) => s.inspectorOpen);
  const setInspectorOpen = useUiStore((s) => s.setInspectorOpen);

  const activeWriteLease = useMemo(() => {
    const key = normalizeCwdForCompare(meta.cwd);
    if (!key) return null;
    return writeLeases.find((l) => normalizeCwdForCompare(l.cwd) === key || l.normCwd === key) ?? null;
  }, [meta.cwd, writeLeases]);

  const [editMemberId, setEditMemberId] = useState<string | null>(null);
  const [addingOpen, setAddingOpen] = useState(false);
  const [costOpen, setCostOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);

  const [newKind, setNewKind] = useState<AgentKind>("codex");
  const [newAlias, setNewAlias] = useState("");
  const [newPersona, setNewPersona] = useState("");

  const runningCount = Object.values(liveMap).filter((x) => x.state === "running").length;
  const costSummary = useMemo(
    () => computeRoomCostSummary(records, meta.members),
    [records, meta.members],
  );

  const toggleRoutingMode = () => {
    const nextMode =
      meta.routing.defaultMode === "all_parallel" ? "last_or_moderator" : "all_parallel";
    void updateRoomMeta(meta.roomId, {
      routing: { ...meta.routing, defaultMode: nextMode },
    });
  };

  const toggleMute = (member: RoomMember) => {
    const nextMembers = meta.members.map((m) =>
      m.memberId === member.memberId ? { ...m, muted: !m.muted } : m,
    );
    void updateRoomMeta(meta.roomId, { members: nextMembers });
  };

  const removeMember = (memberId: string) => {
    if (meta.members.length <= 2) return;
    const nextMembers = meta.members.filter((m) => m.memberId !== memberId);
    setEditMemberId(null);
    void updateRoomMeta(meta.roomId, { members: nextMembers });
  };

  const handleAddMember = () => {
    const id = `m_${Date.now().toString(36)}`;
    const alias = newAlias.trim() || AGENT_META[newKind].label;
    const nextMember: RoomMember = {
      memberId: id,
      agentKind: newKind,
      alias,
      model: null,
      thinkingLevel: null,
      permissionMode: null,
      persona: newPersona.trim(),
      muted: false,
      nativeSessionPath: null,
      nativeRemoteSessionId: null,
      workerSessionId: `roomsess_${meta.roomId}_${id}`,
    };
    void updateRoomMeta(meta.roomId, { members: [...meta.members, nextMember] });
    setNewAlias("");
    setNewPersona("");
    setAddingOpen(false);
  };

  const editingMember = editMemberId
    ? meta.members.find((m) => m.memberId === editMemberId) ?? null
    : null;

  return (
    <header className="shrink-0 border-b border-line bg-bg">
      {/* 第一行：与单聊 StageHead 同高 (--bar-h) */}
      <div className="bar gap-3 border-b-0 px-5">
        <Users className="h-4 w-4 shrink-0 text-accent" />
        <h1 className="min-w-0 truncate text-lead font-semibold text-fg">{meta.title}</h1>
        <span
          className="flex min-w-0 shrink items-center gap-1 text-label text-fg-3"
          title={meta.cwd}
        >
          <Folder className="h-[14px] w-[14px] shrink-0 text-fg-4" />
          <span className="truncate">{baseName(meta.cwd)}</span>
        </span>
        {activeWriteLease && (
          <Badge
            tone="warn"
            className="shrink-0 gap-1"
            title={`当前工作区写租约持有人：${activeWriteLease.holder.label}`}
          >
            <Lock className="h-3 w-3" />
            写租约: {activeWriteLease.holder.label}
          </Badge>
        )}

        <div className="ml-auto flex shrink-0 items-center gap-2">
          {/* 路由模式快速切换 */}
          <button
            type="button"
            onClick={toggleRoutingMode}
            className="flex h-7 items-center gap-1 rounded-md border border-edge bg-card px-2 text-meta text-fg-2 transition-colors duration-fast ease-out hover:border-line-2 hover:text-fg"
            title="点击切换未 @ 时的默认路由模式"
          >
            {meta.routing.defaultMode === "all_parallel" ? "默认：全员并行(只读)" : "默认：上次/主持"}
          </button>

          {/* 累计费用明细按钮 */}
          <div className="relative">
            <button
              type="button"
              onClick={() => setCostOpen((v) => !v)}
              className="flex h-7 items-center gap-1 rounded-md px-2 font-mono text-meta tabular-nums text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
              title="查看群聊各成员累计用量与花费"
            >
              <Coins className="h-3 w-3" />
              <span>
                {costSummary.totalCost != null
                  ? `$${costSummary.totalCost.toFixed(costSummary.totalCost < 0.01 ? 4 : 2)}`
                  : costSummary.totalTokens > 0
                    ? `${(costSummary.totalTokens / 1000).toFixed(1)}k tok`
                    : "无数据"}
              </span>
            </button>
            {costOpen && (
              <>
                <div className="fixed inset-0 z-40" onClick={() => setCostOpen(false)} />
                <div className="popover absolute right-0 top-full z-50 mt-1 w-72 p-3 view-in-soft">
                  <div className="mb-2 text-label font-medium text-fg">成员用量与花费明细</div>
                  <div className="space-y-2">
                    {costSummary.byMember.map((b) => (
                      <div
                        key={b.memberId}
                        className="flex items-center justify-between gap-2 text-meta tabular-nums"
                      >
                        <span className="flex min-w-0 items-center gap-2">
                          <AgentBadge kind={b.agentKind} size="sm" />
                          <span className="truncate text-fg-2">{b.alias}</span>
                          <span className="text-fg-4">({b.turns}轮)</span>
                        </span>
                        <span className="shrink-0 font-mono text-fg-3">
                          {b.cost != null
                            ? `$${b.cost.toFixed(4)}`
                            : b.input + b.output > 0
                              ? `${((b.input + b.output) / 1000).toFixed(1)}k`
                              : "无数据"}
                        </span>
                      </div>
                    ))}
                  </div>
                </div>
              </>
            )}
          </div>

          {/* 全部停止按钮 */}
          {runningCount > 0 && (
            <button
              type="button"
              onClick={() => void stopAll(meta.roomId)}
              className="flex h-7 items-center gap-1 rounded-md bg-[color-mix(in_srgb,var(--err)_14%,transparent)] px-2 text-meta font-medium text-err transition-colors duration-fast ease-out hover:bg-[color-mix(in_srgb,var(--err)_22%,transparent)]"
              title="并发中止全部在途成员"
            >
              <Square className="h-[10px] w-[10px] fill-current" />
              全部停止 ({runningCount})
            </button>
          )}

          <button
            type="button"
            onClick={() => setInspectorOpen(!inspectorOpen)}
            className={`grid h-8 w-8 place-items-center rounded-md transition duration-fast ease-out ${
              inspectorOpen
                ? "bg-card text-fg shadow-[var(--shadow-sm),inset_0_0_0_1px_var(--edge)]"
                : "text-fg-3 hover:bg-hover hover:text-fg"
            }`}
            title={inspectorOpen ? "收起检查器" : "展开检查器"}
            aria-label="检查器"
          >
            <PanelRight className="h-4 w-4" />
          </button>

          <div className="relative">
            <button
              type="button"
              onClick={() => setMenuOpen((v) => !v)}
              className="grid h-8 w-8 place-items-center rounded-md text-fg-3 transition duration-fast ease-out hover:bg-hover hover:text-fg"
              aria-label="更多"
            >
              <MoreHorizontal className="h-4 w-4" />
            </button>
            {menuOpen && (
              <>
                <div className="fixed inset-0 z-40" onClick={() => setMenuOpen(false)} />
                <div className="popover absolute right-0 top-full z-50 mt-1 w-44 p-1 view-in-soft">
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false);
                      void updateRoomMeta(meta.roomId, {
                        routing: { ...meta.routing, autoRelay: !meta.routing.autoRelay },
                      });
                    }}
                    className="flex h-8 w-full items-center justify-between rounded-md px-3 text-left text-label text-fg-2 hover:bg-hover hover:text-fg"
                  >
                    <span>自动接力</span>
                    <span className="font-mono text-meta text-fg-4">
                      {meta.routing.autoRelay ? "开" : "关"}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setMenuOpen(false);
                      void deleteRoom(meta.roomId);
                    }}
                    className="flex h-8 w-full items-center gap-2 rounded-md px-3 text-left text-label text-err hover:bg-[color-mix(in_srgb,var(--err)_10%,transparent)]"
                  >
                    <Trash2 className="h-[14px] w-[14px]" />
                    删除群聊
                  </button>
                </div>
              </>
            )}
          </div>
        </div>
      </div>

      {/* 第二行：可交互成员芯片栏 */}
      <div className="flex flex-wrap items-center gap-2 px-5 pb-2">
        {meta.members.map((m) => {
          const isRunning = liveMap[m.memberId]?.state === "running";
          const isEditing = editMemberId === m.memberId;
          return (
            <div key={m.memberId} className="relative">
              <button
                type="button"
                onClick={() => setEditMemberId(isEditing ? null : m.memberId)}
                className={`flex h-7 items-center gap-2 rounded-full border px-2 text-meta transition-colors duration-fast ease-out ${
                  m.muted
                    ? "border-line bg-well text-fg-4 opacity-70"
                    : isRunning
                      ? "border-accent bg-accent-soft text-fg"
                      : "border-edge bg-card text-fg-2 hover:border-line-2 hover:text-fg"
                }`}
                title={m.persona ? `${m.alias} · ${m.persona}` : m.alias}
              >
                {isRunning && <span className="live-dot" />}
                <AgentBadge kind={m.agentKind} size="sm" />
                <span className="max-w-[120px] truncate font-medium">{m.alias}</span>
                {m.muted && <VolumeX className="h-3 w-3 text-fg-4" />}
              </button>

              {isEditing && editingMember && (
                <>
                  <div className="fixed inset-0 z-40" onClick={() => setEditMemberId(null)} />
                  <div className="popover absolute left-0 top-full z-50 mt-1 w-64 space-y-3 p-3 view-in-soft">
                    <div className="flex items-center justify-between">
                      <span className="flex items-center gap-2 text-label font-semibold text-fg">
                        <AgentBadge kind={editingMember.agentKind} size="sm" />
                        {editingMember.alias}
                      </span>
                      <button
                        type="button"
                        onClick={() => toggleMute(editingMember)}
                        className="inline-flex h-6 items-center gap-1 rounded px-2 text-meta text-fg-2 hover:bg-hover"
                      >
                        {editingMember.muted ? (
                          <>
                            <Volume2 className="h-3 w-3" /> 取消静音
                          </>
                        ) : (
                          <>
                            <VolumeX className="h-3 w-3" /> 静音
                          </>
                        )}
                      </button>
                    </div>
                    {editingMember.persona && (
                      <p className="rounded bg-well px-2 py-1 text-meta text-fg-3">
                        人设：{editingMember.persona}
                      </p>
                    )}
                    {editingMember.model && (
                      <p className="font-mono text-meta text-fg-4">模型：{editingMember.model}</p>
                    )}
                    <div className="flex items-center justify-between border-t border-line pt-2">
                      <button
                        type="button"
                        onClick={() => {
                          void updateRoomMeta(meta.roomId, {
                            routing: { ...meta.routing, moderatorMemberId: editingMember.memberId },
                          });
                          setEditMemberId(null);
                        }}
                        className="text-meta text-fg-2 hover:text-fg hover:underline"
                      >
                        设为默认主持人
                      </button>
                      {meta.members.length > 2 && (
                        <button
                          type="button"
                          onClick={() => removeMember(editingMember.memberId)}
                          className="text-meta text-err hover:underline"
                        >
                          移出群聊
                        </button>
                      )}
                    </div>
                  </div>
                </>
              )}
            </div>
          );
        })}

        {/* + 拉人按钮 */}
        <div className="relative">
          <button
            type="button"
            onClick={() => setAddingOpen((v) => !v)}
            className="flex h-7 items-center gap-1 rounded-full border border-dashed border-line-2 px-2 text-meta text-fg-3 transition-colors duration-fast ease-out hover:border-fg-3 hover:text-fg"
            title="添加新成员进入群聊"
          >
            <Plus className="h-3 w-3" />
            <span>拉人</span>
          </button>
          {addingOpen && (
            <>
              <div className="fixed inset-0 z-40" onClick={() => setAddingOpen(false)} />
              <div className="popover absolute left-0 top-full z-50 mt-1 w-64 space-y-2 p-3 view-in-soft">
                <div className="text-label font-medium text-fg">添加群成员</div>
                <Select
                  value={newKind}
                  onChange={(v) => setNewKind(v as AgentKind)}
                  options={agents
                    .filter((a) => a.available)
                    .map((a) => ({ value: a.kind, label: a.label }))}
                  className="w-full"
                />
                <Input
                  density="sm"
                  value={newAlias}
                  onChange={(e) => setNewAlias(e.target.value)}
                  placeholder="成员代号（如 Codex-审查）"
                />
                <Input
                  density="sm"
                  value={newPersona}
                  onChange={(e) => setNewPersona(e.target.value)}
                  placeholder="角色人设（可选）"
                />
                <div className="flex justify-end gap-2 pt-1">
                  <Button size="sm" onClick={() => setAddingOpen(false)}>
                    取消
                  </Button>
                  <Button size="sm" variant="primary" onClick={handleAddMember}>
                    加入
                  </Button>
                </div>
              </div>
            </>
          )}
        </div>
      </div>
    </header>
  );
}
