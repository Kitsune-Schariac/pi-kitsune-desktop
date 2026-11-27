// 新建多 Agent 群聊模态框: 选择工作目录、房间标题、添加 >=2 名成员（支持同后端不同模型/别名/人设）、路由与接力偏好。
import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { FolderOpen, Plus, Trash2, Users, X } from "lucide-react";
import { AGENT_META, type AgentKind } from "../../lib/agent";
import type { CreateRoomMemberInput, RoomRoutingMode } from "../../lib/room";
import { useAgentsStore } from "../../store/agents";
import { useRoomsStore } from "../../store/rooms";
import { useSessionStore } from "../../store/session";
import { AgentBadge } from "../AgentBadge";
import { Button, Input, Segmented, Select, Switch } from "../ui";

interface MemberDraft {
  key: string;
  agentKind: AgentKind;
  alias: string;
  model: string;
  persona: string;
}

export function RoomCreateModal({
  defaultCwd = "",
  onClose,
}: {
  defaultCwd?: string;
  onClose: () => void;
}) {
  const agents = useAgentsStore((s) => s.agents);
  const available = agents.filter((a) => a.available);
  const createRoom = useRoomsStore((s) => s.createRoom);

  const [cwd, setCwd] = useState(defaultCwd);
  const [title, setTitle] = useState("");
  const [defaultMode, setDefaultMode] = useState<RoomRoutingMode>("last_or_moderator");
  const [autoRelay, setAutoRelay] = useState(false);
  const [maxHops, setMaxHops] = useState(2);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const [members, setMembers] = useState<MemberDraft[]>(() => {
    const first = available[0]?.kind ?? "pi";
    const second = available[1]?.kind ?? (first === "codex" ? "claude" : "codex");
    return [
      {
        key: crypto.randomUUID(),
        agentKind: first,
        alias: AGENT_META[first].label,
        model: "",
        persona: "主架构师与方案统筹",
      },
      {
        key: crypto.randomUUID(),
        agentKind: second,
        alias: first === second ? `${AGENT_META[second].label}-2` : AGENT_META[second].label,
        model: "",
        persona: "严格代码审查与边界核查",
      },
    ];
  });

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const pickDir = async () => {
    try {
      const dir = await open({ directory: true, multiple: false, title: "选择群聊共享项目目录" });
      if (typeof dir === "string") setCwd(dir);
    } catch {
      /* ignore */
    }
  };

  const addMember = () => {
    const nextKind = available[members.length % Math.max(1, available.length)]?.kind ?? "pi";
    const countSame = members.filter((m) => m.agentKind === nextKind).length;
    setMembers((prev) => [
      ...prev,
      {
        key: crypto.randomUUID(),
        agentKind: nextKind,
        alias:
          countSame === 0
            ? AGENT_META[nextKind].label
            : `${AGENT_META[nextKind].label}-${countSame + 1}`,
        model: "",
        persona: "",
      },
    ]);
  };

  const handleSubmit = async () => {
    if (!cwd.trim()) {
      setError("请先选择群聊工作目录");
      return;
    }
    if (members.length < 2) {
      setError("群聊至少需要 2 名成员");
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      const payload: CreateRoomMemberInput[] = members.map((m) => ({
        agentKind: m.agentKind,
        alias: m.alias.trim() || AGENT_META[m.agentKind].label,
        model: m.model.trim() || null,
        persona: m.persona.trim(),
      }));
      await createRoom(title.trim(), cwd.trim(), payload, {
        defaultMode,
        autoRelay,
        maxHops,
      });
      // 切进群聊视图时无需启动任何成员进程（严格懒启动）
      useSessionStore.getState().notify("多 Agent 群聊已创建（成员按需懒启动）", "info");
      onClose();
    } catch (e) {
      setError(String(e));
    }
    setSubmitting(false);
  };

  const agentOptions = (available.length > 0 ? available : agents).map((a) => ({
    value: a.kind,
    label: `${a.label}${a.available ? "" : " (未安装)"}`,
  }));

  return (
    <div
      data-overlay
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="flex max-h-[86vh] w-[620px] max-w-full flex-col overflow-hidden rounded-xl border border-edge bg-popover shadow-lg view-in-soft">
        <div className="bar justify-between pl-5 pr-3">
          <div className="flex items-center gap-2 text-lead font-semibold text-fg">
            <Users className="h-4 w-4 text-accent" />
            <span>新建多 Agent 群聊</span>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="grid h-8 w-8 place-items-center rounded-md text-fg-4 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
            aria-label="关闭"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-5 overflow-y-auto px-5 py-4">
          {error && (
            <div className="rounded-md bg-[color-mix(in_srgb,var(--err)_10%,transparent)] px-3 py-2 text-body text-err">
              {error}
            </div>
          )}

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div className="space-y-1">
              <label className="text-label text-fg-3">群聊名称（留空按目录自动命名）</label>
              <Input
                value={title}
                onChange={(e) => setTitle(e.target.value)}
                placeholder="例如：架构评审室"
              />
            </div>
            <div className="space-y-1">
              <label className="text-label text-fg-3">共享工作目录</label>
              <div className="flex gap-2">
                <Input
                  value={cwd}
                  onChange={(e) => setCwd(e.target.value)}
                  placeholder="选择项目路径…"
                  className="min-w-0 flex-1 font-mono"
                />
                <Button onClick={() => void pickDir()} title="浏览文件夹">
                  <FolderOpen className="h-4 w-4" />
                </Button>
              </div>
            </div>
          </div>

          {/* 成员列表 */}
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <span className="text-label font-medium text-fg-2">
                群成员 ({members.length}) · 支持同后端不同模型与人设
              </span>
              <Button size="sm" onClick={addMember} disabled={members.length >= 6}>
                <Plus className="h-3 w-3" />
                添加成员
              </Button>
            </div>

            <div className="space-y-2">
              {members.map((m, idx) => (
                <div
                  key={m.key}
                  className="grid grid-cols-1 gap-2 rounded-lg border border-edge bg-card p-3 sm:grid-cols-[136px_1fr_1fr_auto]"
                >
                  <div className="flex items-center gap-2">
                    <AgentBadge kind={m.agentKind} size="sm" />
                    <Select
                      value={m.agentKind}
                      onChange={(val) =>
                        setMembers((prev) =>
                          prev.map((x) =>
                            x.key === m.key ? { ...x, agentKind: val as AgentKind } : x,
                          ),
                        )
                      }
                      options={agentOptions}
                      className="min-w-0 flex-1"
                    />
                  </div>
                  <Input
                    density="sm"
                    value={m.alias}
                    onChange={(e) =>
                      setMembers((prev) =>
                        prev.map((x) => (x.key === m.key ? { ...x, alias: e.target.value } : x)),
                      )
                    }
                    placeholder={`成员代号 #${idx + 1}`}
                  />
                  <Input
                    density="sm"
                    value={m.persona}
                    onChange={(e) =>
                      setMembers((prev) =>
                        prev.map((x) => (x.key === m.key ? { ...x, persona: e.target.value } : x)),
                      )
                    }
                    placeholder="角色人设（可选）"
                  />
                  <div className="flex items-center gap-2">
                    <Input
                      density="sm"
                      value={m.model}
                      onChange={(e) =>
                        setMembers((prev) =>
                          prev.map((x) => (x.key === m.key ? { ...x, model: e.target.value } : x)),
                        )
                      }
                      placeholder="指定模型（可选）"
                      className="w-28"
                    />
                    <button
                      type="button"
                      disabled={members.length <= 2}
                      onClick={() => setMembers((prev) => prev.filter((x) => x.key !== m.key))}
                      className="grid h-7 w-7 shrink-0 place-items-center rounded-md text-fg-4 transition-colors duration-fast ease-out hover:bg-hover hover:text-err disabled:opacity-30"
                      title="移除成员"
                    >
                      <Trash2 className="h-[14px] w-[14px]" />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </div>

          {/* 路由与接力偏好 */}
          <div className="space-y-3 rounded-lg border border-edge bg-card p-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-label text-fg-2">未显式 @ 时的默认路由</span>
              <Segmented
                size="sm"
                value={defaultMode}
                onChange={setDefaultMode}
                ariaLabel="默认路由"
                options={[
                  { value: "last_or_moderator", label: "上次/主持人" },
                  { value: "all_parallel", label: "全员并行 (只读)" },
                ]}
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
              <div className="space-y-1">
                <div className="text-label text-fg-2">自动接力（关闭时默认展示「建议接力」芯片）</div>
                <div className="text-meta text-fg-4">
                  成员回复中出现 @他人 时，开启将自动接力最多 {maxHops} 跳
                </div>
              </div>
              <div className="flex items-center gap-3">
                {autoRelay && (
                  <Input
                    density="sm"
                    type="number"
                    min={1}
                    max={5}
                    value={maxHops}
                    onChange={(e) =>
                      setMaxHops(Math.max(1, Math.min(5, Number(e.target.value) || 2)))
                    }
                    className="w-16"
                    title="最大自动接力跳数 (1-5)"
                  />
                )}
                <Switch
                  checked={autoRelay}
                  onChange={setAutoRelay}
                  ariaLabel="自动接力"
                />
              </div>
            </div>
          </div>
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-line px-5 py-3">
          <Button onClick={onClose}>取消</Button>
          <Button variant="primary" onClick={() => void handleSubmit()} disabled={submitting}>
            {submitting ? "创建中…" : "创建群聊"}
          </Button>
        </div>
      </div>
    </div>
  );
}
