// 群聊头部 (RoomStageHead): 顶行 (群聊名、完整路径、收纳入口)、可交互成员芯片栏（运行点/模型标签/静音/
// 点击编辑配置/+ 拉人）与成员条右侧的默认路由切换、累计费用明细弹层、一键全停。
// 写租约、自动接力、删除群聊收进右上角卡片 (shell/DockFooter RoomDockFooter)。
import { useEffect, useMemo, useState } from "react";
import {
  Check,
  Coins,
  Plus,
  Square,
  Users,
  Volume2,
  VolumeX,
} from "lucide-react";
import { AGENT_META, PERMISSION_MODE_LABELS, type AgentKind } from "../../lib/agent";
import {
  computeRoomCostSummary,
  formatShortModelLabel,
  type RoomMember,
  type RoomMeta,
} from "../../lib/room";
import {
  THINKING_LEVEL_LABELS,
  resolveThinkingLevels,
  useAgentModelsStore,
} from "../../store/agentModels";
import { useAgentsStore } from "../../store/agents";
import { EMPTY_ROOM_LIVE, EMPTY_ROOM_RECORDS, useRoomsStore } from "../../store/rooms";
import { useSessionStore } from "../../store/session";
import { AgentBadge } from "../AgentBadge";
import { Button, Input, Select } from "../ui";
import { DockFace } from "../shell/Inspector";
import { AgentModelPicker } from "./AgentModelPicker";

interface MemberEditDraft {
  alias: string;
  provider: string | null;
  model: string | null;
  thinkingLevel: string | null;
  permissionMode: string | null;
  persona: string;
}

export function RoomStageHead({ meta }: { meta: RoomMeta }) {
  const records = useRoomsStore((s) => s.recordsById[meta.roomId] ?? EMPTY_ROOM_RECORDS);
  const liveMap = useRoomsStore((s) => s.liveByRoom[meta.roomId] ?? EMPTY_ROOM_LIVE);
  const updateRoomMeta = useRoomsStore((s) => s.updateRoomMeta);
  const stopAll = useRoomsStore((s) => s.stopAll);
  const agents = useAgentsStore((s) => s.agents);
  const catalogByKind = useAgentModelsStore((s) => s.catalogByKind);
  const loadCatalog = useAgentModelsStore((s) => s.loadCatalog);


  const [editMemberId, setEditMemberId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState<MemberEditDraft | null>(null);
  const [savingMember, setSavingMember] = useState(false);

  const [addingOpen, setAddingOpen] = useState(false);
  const [costOpen, setCostOpen] = useState(false);

  const availableAgents = useMemo(() => agents.filter((a) => a.available), [agents]);
  const [newKind, setNewKind] = useState<AgentKind>("codex");
  const [newAlias, setNewAlias] = useState("");
  const [newProvider, setNewProvider] = useState<string | null>(null);
  const [newModel, setNewModel] = useState<string | null>(null);
  const [newThinking, setNewThinking] = useState<string | null>(null);
  const [newPermission, setNewPermission] = useState<string | null>(null);
  const [newPersona, setNewPersona] = useState("");

  // 切群聊时关闭打开的弹层
  useEffect(() => {
    setEditMemberId(null);
    setEditDraft(null);
    setAddingOpen(false);
    setCostOpen(false);
  }, [meta.roomId]);

  const runningCount = Object.values(liveMap).filter((x) => x.state === "running").length;
  const costSummary = useMemo(
    () => computeRoomCostSummary(records, meta.members),
    [records, meta.members],
  );

  const openMemberEditor = (m: RoomMember) => {
    if (editMemberId === m.memberId) {
      setEditMemberId(null);
      setEditDraft(null);
      return;
    }
    void loadCatalog(m.agentKind, false);
    setAddingOpen(false);
    setEditMemberId(m.memberId);
    setEditDraft({
      alias: m.alias,
      provider: m.provider ?? null,
      model: m.model ?? null,
      thinkingLevel: m.thinkingLevel ?? null,
      permissionMode: m.permissionMode ?? null,
      persona: m.persona ?? "",
    });
  };

  const openAddPopover = () => {
    const nextOpen = !addingOpen;
    setAddingOpen(nextOpen);
    if (nextOpen) {
      setEditMemberId(null);
      setEditDraft(null);
      const pickedKind = availableAgents.some((a) => a.kind === newKind)
        ? newKind
        : availableAgents[0]?.kind ?? "pi";
      setNewKind(pickedKind);
      void loadCatalog(pickedKind, false);
    }
  };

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
    setEditDraft(null);
    void updateRoomMeta(meta.roomId, { members: nextMembers });
  };

  const saveMemberDraft = async (member: RoomMember) => {
    if (!editDraft || savingMember) return;
    setSavingMember(true);
    try {
      const nextMembers = meta.members.map((m) =>
        m.memberId === member.memberId
          ? {
              ...m,
              alias: editDraft.alias.trim() || AGENT_META[m.agentKind].label,
              provider: editDraft.provider?.trim() || null,
              model: editDraft.model?.trim() || null,
              thinkingLevel: editDraft.thinkingLevel?.trim() || null,
              permissionMode: editDraft.permissionMode?.trim() || null,
              persona: editDraft.persona.trim(),
            }
          : m,
      );
      await updateRoomMeta(meta.roomId, { members: nextMembers });
      useSessionStore.getState().notify(`已更新成员「${editDraft.alias.trim() || member.alias}」配置`, "info");
      setEditMemberId(null);
      setEditDraft(null);
    } catch (e) {
      useSessionStore.getState().notify(`保存成员配置失败: ${String(e)}`, "error");
    }
    setSavingMember(false);
  };

  const handleAddMember = async () => {
    const id = `m_${Date.now().toString(36)}`;
    const alias = newAlias.trim() || AGENT_META[newKind].label;
    const nextMember: RoomMember = {
      memberId: id,
      agentKind: newKind,
      alias,
      provider: newProvider?.trim() || null,
      model: newModel?.trim() || null,
      thinkingLevel: newThinking?.trim() || null,
      permissionMode: newPermission?.trim() || null,
      persona: newPersona.trim(),
      muted: false,
      nativeSessionPath: null,
      nativeRemoteSessionId: null,
      workerSessionId: `roomsess_${meta.roomId}_${id}`,
    };
    try {
      await updateRoomMeta(meta.roomId, { members: [...meta.members, nextMember] });
      setNewAlias("");
      setNewProvider(null);
      setNewModel(null);
      setNewThinking(null);
      setNewPermission(null);
      setNewPersona("");
      setAddingOpen(false);
    } catch (e) {
      useSessionStore.getState().notify(`添加成员失败: ${String(e)}`, "error");
    }
  };

  const editingMember = editMemberId
    ? meta.members.find((m) => m.memberId === editMemberId) ?? null
    : null;

  const newCatalog = catalogByKind[newKind];
  const newThinkingLevels = resolveThinkingLevels(newKind, newCatalog, newProvider, newModel);
  const newPermModes =
    newCatalog?.permissionModes ??
    agents.find((a) => a.kind === newKind)?.capabilities.permissionModes ??
    [];

  return (
    // 群聊头: 第一行与单聊顶行同一套 (群聊图标 + 群聊名 + 完整路径 + 收纳入口, 整行可拖动窗口);
    // 第二行成员条保留, 路由模式 / 用量明细 / 全部停止放在成员条右侧。
    // 整块压在收纳卡片之上 (z-35): 卡片从入口下方长出时从成员条后面穿过, 不盖住芯片
    <header className="stage-head relative z-[35] shrink-0">
      <div className="top-row" data-tauri-drag-region="deep">
        <Users className="h-4 w-4 shrink-0 text-fg-3" />
        <h1 className="top-title" title={`${meta.title} · ${meta.cwd}`}>
          {meta.title}
        </h1>
        <span className="top-path" data-path title={meta.cwd}>
          {meta.cwd}
        </span>
        <DockFace status={runningCount > 0 ? "running" : "idle"} />
      </div>

      {/* 第二行：可交互成员芯片栏 + 右侧群聊操作 */}
      <div className="flex items-start gap-2 px-6 pb-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
          {meta.members.map((m) => {
            const isRunning = liveMap[m.memberId]?.state === "running";
            const isEditing = editMemberId === m.memberId;
            const isModerator = meta.routing.moderatorMemberId === m.memberId;
            const shortModel = formatShortModelLabel(m.model);
            const editCatalog = catalogByKind[m.agentKind];
            const editThinkingLevels = editDraft
              ? resolveThinkingLevels(m.agentKind, editCatalog, editDraft.provider, editDraft.model)
              : [];
            const editPermModes =
              editCatalog?.permissionModes ??
              agents.find((a) => a.kind === m.agentKind)?.capabilities.permissionModes ??
              [];

            return (
              <div key={m.memberId} className="relative">
                <button
                  type="button"
                  onClick={() => openMemberEditor(m)}
                  className={`flex h-7 items-center gap-2 rounded-full border px-2 text-meta transition-colors duration-fast ease-out ${
                    m.muted
                      ? "border-line bg-well text-fg-4 opacity-70"
                      : isRunning
                        ? "border-accent bg-accent-soft text-fg"
                        : isEditing
                          ? "border-line-2 bg-card text-fg shadow-sm"
                          : "border-edge bg-card text-fg-2 hover:border-line-2 hover:text-fg"
                  }`}
                  title={[
                    m.alias,
                    m.model ? (m.provider ? `${m.provider}/${m.model}` : m.model) : "默认模型",
                    m.thinkingLevel ? `思考:${m.thinkingLevel}` : null,
                    m.persona || null,
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                >
                  {isRunning && <span className="live-dot" />}
                  <AgentBadge kind={m.agentKind} size="sm" />
                  <span className="max-w-[110px] truncate font-medium">{m.alias}</span>
                  {shortModel && (
                    <span className="max-w-[120px] truncate text-meta text-fg-4">
                      {shortModel}
                    </span>
                  )}
                  {m.muted && <VolumeX className="h-3 w-3 text-fg-4" />}
                </button>

                {isEditing && editingMember && editDraft && (
                  <>
                    <div
                      className="fixed inset-0 z-40"
                      onClick={() => {
                        setEditMemberId(null);
                        setEditDraft(null);
                      }}
                    />
                    <div className="popover absolute left-0 top-full z-50 mt-1 w-80 space-y-3 p-3 view-in-soft">
                      <div className="flex items-center justify-between gap-2">
                        <span className="flex min-w-0 items-center gap-2 text-label font-semibold text-fg">
                          <AgentBadge kind={editingMember.agentKind} size="sm" />
                          <span className="truncate">{AGENT_META[editingMember.agentKind].label}</span>
                          {isModerator && (
                            <span className="rounded bg-well px-1 text-meta font-normal text-fg-4">
                              主持人
                            </span>
                          )}
                        </span>
                        <button
                          type="button"
                          onClick={() => toggleMute(editingMember)}
                          className="inline-flex h-6 shrink-0 items-center gap-1 rounded px-2 text-meta text-fg-2 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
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

                      <div className="space-y-2">
                        <div className="space-y-1">
                          <label className="text-meta text-fg-4">成员代号</label>
                          <Input
                            density="sm"
                            value={editDraft.alias}
                            onChange={(e) =>
                              setEditDraft({ ...editDraft, alias: e.target.value })
                            }
                            placeholder="成员代号"
                          />
                        </div>

                        <div className="space-y-1">
                          <label className="text-meta text-fg-4">模型</label>
                          <AgentModelPicker
                            agentKind={editingMember.agentKind}
                            provider={editDraft.provider}
                            model={editDraft.model}
                            onChange={(next) => {
                              const allowed = resolveThinkingLevels(
                                editingMember.agentKind,
                                editCatalog,
                                next.provider,
                                next.model,
                              );
                              const keepThinking =
                                editDraft.thinkingLevel && allowed.includes(editDraft.thinkingLevel);
                              setEditDraft({
                                ...editDraft,
                                provider: next.provider,
                                model: next.model,
                                thinkingLevel: keepThinking ? editDraft.thinkingLevel : null,
                              });
                            }}
                            className="w-full"
                          />
                        </div>

                        <div
                          className={`grid gap-2 ${editPermModes.length > 0 ? "grid-cols-2" : "grid-cols-1"}`}
                        >
                          <div className="space-y-1">
                            <label className="text-meta text-fg-4">思考深度</label>
                            <Select
                              density="sm"
                              value={editDraft.thinkingLevel ?? ""}
                              onChange={(val) =>
                                setEditDraft({ ...editDraft, thinkingLevel: val || null })
                              }
                              options={[
                                { value: "", label: "默认" },
                                ...editThinkingLevels.map((lv) => ({
                                  value: lv,
                                  label: THINKING_LEVEL_LABELS[lv] ?? lv,
                                })),
                              ]}
                              className="w-full"
                            />
                          </div>
                          {editPermModes.length > 0 && (
                            <div className="space-y-1">
                              <label className="text-meta text-fg-4">权限模式</label>
                              <Select
                                density="sm"
                                value={editDraft.permissionMode ?? ""}
                                onChange={(val) =>
                                  setEditDraft({ ...editDraft, permissionMode: val || null })
                                }
                                options={[
                                  { value: "", label: "默认" },
                                  ...editPermModes.map((pm) => ({
                                    value: pm,
                                    label: PERMISSION_MODE_LABELS[pm] ?? pm,
                                  })),
                                ]}
                                className="w-full"
                              />
                            </div>
                          )}
                        </div>

                        <div className="space-y-1">
                          <label className="text-meta text-fg-4">角色人设</label>
                          <Input
                            density="sm"
                            value={editDraft.persona}
                            onChange={(e) =>
                              setEditDraft({ ...editDraft, persona: e.target.value })
                            }
                            placeholder="角色人设与分工职责（可选）"
                          />
                        </div>
                      </div>

                      <div className="flex items-center justify-between gap-2 border-t border-line pt-2">
                        <div className="flex items-center gap-3">
                          {!isModerator && (
                            <button
                              type="button"
                              onClick={() => {
                                void updateRoomMeta(meta.roomId, {
                                  routing: {
                                    ...meta.routing,
                                    moderatorMemberId: editingMember.memberId,
                                  },
                                });
                                setEditMemberId(null);
                                setEditDraft(null);
                              }}
                              className="text-meta text-fg-3 hover:text-fg hover:underline"
                            >
                              设为主持
                            </button>
                          )}
                          {meta.members.length > 2 && (
                            <button
                              type="button"
                              onClick={() => removeMember(editingMember.memberId)}
                              className="text-meta text-err hover:underline"
                            >
                              移出
                            </button>
                          )}
                        </div>
                        <Button
                          size="sm"
                          variant="primary"
                          disabled={savingMember}
                          onClick={() => void saveMemberDraft(editingMember)}
                        >
                          <Check className="h-3 w-3" />
                          {savingMember ? "保存中…" : "保存"}
                        </Button>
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
              onClick={openAddPopover}
              className="flex h-7 items-center gap-1 rounded-full border border-dashed border-line-2 px-2 text-meta text-fg-3 transition-colors duration-fast ease-out hover:border-fg-3 hover:text-fg"
              title="添加新成员进入群聊"
            >
              <Plus className="h-3 w-3" />
              <span>拉人</span>
            </button>
            {addingOpen && (
              <>
                <div className="fixed inset-0 z-40" onClick={() => setAddingOpen(false)} />
                <div className="popover absolute left-0 top-full z-50 mt-1 w-80 space-y-2 p-3 view-in-soft">
                  <div className="text-label font-medium text-fg">添加群成员</div>
                  <div className="flex items-center gap-2">
                    <AgentBadge kind={newKind} size="sm" />
                    <Select
                      density="sm"
                      value={newKind}
                      onChange={(v) => {
                        const next = v as AgentKind;
                        setNewKind(next);
                        setNewProvider(null);
                        setNewModel(null);
                        setNewThinking(null);
                        setNewPermission(null);
                        void loadCatalog(next, false);
                      }}
                      options={(availableAgents.length > 0 ? availableAgents : agents).map((a) => ({
                        value: a.kind,
                        label: `${a.label}${a.available ? "" : " (未安装)"}`,
                      }))}
                      className="min-w-0 flex-1"
                    />
                  </div>
                  <Input
                    density="sm"
                    value={newAlias}
                    onChange={(e) => setNewAlias(e.target.value)}
                    placeholder={`成员代号（如 ${AGENT_META[newKind].badge}-审查）`}
                  />
                  <AgentModelPicker
                    agentKind={newKind}
                    provider={newProvider}
                    model={newModel}
                    onChange={(next) => {
                      setNewProvider(next.provider);
                      setNewModel(next.model);
                      setNewThinking(null);
                    }}
                    className="w-full"
                  />
                  <div
                    className={`grid gap-2 ${newPermModes.length > 0 ? "grid-cols-2" : "grid-cols-1"}`}
                  >
                    <Select
                      density="sm"
                      value={newThinking ?? ""}
                      onChange={(v) => setNewThinking(v || null)}
                      options={[
                        { value: "", label: "思考：默认" },
                        ...newThinkingLevels.map((lv) => ({
                          value: lv,
                          label: THINKING_LEVEL_LABELS[lv] ?? lv,
                        })),
                      ]}
                      className="w-full"
                    />
                    {newPermModes.length > 0 && (
                      <Select
                        density="sm"
                        value={newPermission ?? ""}
                        onChange={(v) => setNewPermission(v || null)}
                        options={[
                          { value: "", label: "权限：默认" },
                          ...newPermModes.map((pm) => ({
                            value: pm,
                            label: PERMISSION_MODE_LABELS[pm] ?? pm,
                          })),
                        ]}
                        className="w-full"
                      />
                    )}
                  </div>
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
                    <Button size="sm" variant="primary" onClick={() => void handleAddMember()}>
                      加入
                    </Button>
                  </div>
                </div>
              </>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-2">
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
              className="flex h-7 items-center gap-1 rounded-md px-2 tabular-nums text-meta text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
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
                        <span className="shrink-0 tabular-nums text-fg-3">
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
        </div>
      </div>
    </header>
  );
}
