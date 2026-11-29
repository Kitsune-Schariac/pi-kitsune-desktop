// 设置窗「跨 Agent 协作」子页: 桥接总开关、伙伴白名单/默认模型/用途描述、每轮次数与预算护栏。
import { useEffect, useState } from "react";
import { CheckCircle2, Lock, Network, RefreshCw, Save, Shield, ShieldAlert } from "lucide-react";
import { AGENT_KINDS, AGENT_META, type AgentKind } from "../../lib/agent";
import type { BridgeConfig } from "../../lib/bridge";
import { useAgentsStore } from "../../store/agents";
import { useBridgeStore } from "../../store/bridge";
import { AgentBadge } from "../AgentBadge";
import { Badge, Button, Card, Checkbox, Input, Switch } from "../ui";

export function BridgePanel() {
  const agents = useAgentsStore((s) => s.agents);
  const loadAgents = useAgentsStore((s) => s.loadAgents);
  const loadConfig = useBridgeStore((s) => s.loadConfig);
  const saveConfig = useBridgeStore((s) => s.saveConfig);

  const [cfg, setCfg] = useState<BridgeConfig | null>(null);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState<{ kind: "ok" | "err"; text: string } | null>(null);

  useEffect(() => {
    void loadConfig().then((c) => {
      if (c) setCfg(c);
    });
    void loadAgents();
  }, [loadConfig, loadAgents]);

  const handleSave = async () => {
    if (!cfg || saving) return;
    setSaving(true);
    setMessage(null);
    try {
      const saved = await saveConfig(cfg);
      setCfg(saved);
      setMessage({
        kind: "ok",
        text: "已保存跨 Agent 协作配置（Pi 下轮自动生效；Claude / Codex / Agy 在新会话生效）",
      });
    } catch (e) {
      setMessage({ kind: "err", text: `保存失败: ${String(e)}` });
    }
    setSaving(false);
  };

  const updatePartner = (
    kind: AgentKind,
    patch: Partial<{ enabled: boolean; defaultModel: string | null; roleDescription: string }>,
  ) => {
    setCfg((prev) => {
      if (!prev) return prev;
      const cur = prev.partners[kind] ?? {
        enabled: true,
        defaultModel: null,
        roleDescription: "",
      };
      return {
        ...prev,
        partners: {
          ...prev.partners,
          [kind]: { ...cur, ...patch },
        },
      };
    });
  };

  return (
    <div className="mx-auto max-w-[920px] space-y-6 px-8 py-8">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-body text-fg-3">
          配置异步子代理编排与跨 Agent 协作（kitsune_list_agents / kitsune_spawn_agent /
          kitsune_send_agent_message / kitsune_inspect_agent / kitsune_stop_agent），零修改用户全局 CLI 配置。
        </p>
        <div className="flex items-center gap-2">
          <Button onClick={() => void loadConfig().then((c) => c && setCfg(c))}>
            <RefreshCw className="h-4 w-4" />
            重新加载
          </Button>
          <Button variant="primary" onClick={() => void handleSave()} disabled={!cfg || saving}>
            <Save className="h-4 w-4" />
            {saving ? "保存中…" : "保存配置"}
          </Button>
        </div>
      </div>

      {message && (
        <div
          className={`rounded-md border px-4 py-2 text-body ${
            message.kind === "ok"
              ? "border-line bg-card text-ok"
              : "border-[color-mix(in_srgb,var(--err)_35%,transparent)] bg-[color-mix(in_srgb,var(--err)_8%,transparent)] text-err"
          }`}
        >
          {message.text}
        </div>
      )}

      {cfg && (
        <>
          {/* 全局开关与安全护栏 */}
          <Card padded className="space-y-4">
            <div className="flex items-center justify-between gap-4">
              <div className="space-y-1">
                <div className="flex items-center gap-2 text-lead font-semibold text-fg">
                  <Network className="h-4 w-4 text-accent" />
                  <span>允许主 Agent 自主咨询其他伙伴（只读 consult）</span>
                </div>
                <p className="text-label text-fg-3">
                  开启后，私聊主会话会动态注入 2 个只读协作工具；所有被调伙伴运行在只读沙箱内，不会改写工作区文件。
                </p>
              </div>
              <div className="flex items-center gap-2">
                <Switch
                  checked={cfg.enabled}
                  onChange={(checked) => setCfg({ ...cfg, enabled: checked })}
                  ariaLabel="允许主 Agent 自主咨询其他伙伴"
                />
                <span className="text-label font-medium text-fg">
                  {cfg.enabled ? "已开启" : "已关闭"}
                </span>
              </div>
            </div>

            {/* Stage 5：显式 opt-in 可写委派开关（默认关闭） */}
            <div className="flex items-start justify-between gap-4 border-t border-line pt-4">
              <div className="space-y-1">
                <div className="flex flex-wrap items-center gap-2 text-lead font-semibold text-fg">
                  <ShieldAlert className="h-4 w-4 text-warn" />
                  <span>允许可写委派（mode = worktree / shared_write）</span>
                  <Badge tone="warn">高权限 · 默认关闭</Badge>
                </div>
                <p className="text-label text-fg-3">
                  开启后，主 Agent 可派发可写异步子代理：推荐 <code>worktree</code> 模式在独立 Git 分支并行改码；<code>shared_write</code> 则与主会话共享当前目录互斥写租约，危险审批将在卡片就地弹出。
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <Switch
                  checked={cfg.allowExecute}
                  onChange={(checked) => setCfg({ ...cfg, allowExecute: checked })}
                  ariaLabel="允许可写委派"
                />
                <span className="text-label font-medium text-fg">
                  {cfg.allowExecute ? "已开启" : "已关闭"}
                </span>
              </div>
            </div>

            <div className="flex items-start justify-between gap-4 border-t border-line pt-4">
              <div className="space-y-1">
                <div className="flex flex-wrap items-center gap-2 text-lead font-semibold text-fg">
                  <span>授权主 Agent 自动合并 Worktree 分支</span>
                  <Badge>默认人工审阅后合并</Badge>
                </div>
                <p className="text-label text-fg-3">
                  开启后（需同时开启可写委派），额外暴露 <code>kitsune_merge_agent_worktree</code> 工具；默认关闭时仅由用户在卡片或「代理」面板审阅 Diff 后手动合并，防止静默合入未验收代码。
                </p>
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <Switch
                  checked={cfg.allowAgentWorktreeMerge}
                  disabled={!cfg.allowExecute}
                  onChange={(checked) =>
                    setCfg({ ...cfg, allowAgentWorktreeMerge: checked })
                  }
                  ariaLabel="授权主 Agent 自动合并 Worktree 分支"
                />
                <span className="text-label font-medium text-fg">
                  {cfg.allowAgentWorktreeMerge ? "已授权" : "仅人工"}
                </span>
              </div>
            </div>

            <div className="grid grid-cols-1 gap-3 border-t border-line pt-4 sm:grid-cols-2 lg:grid-cols-3">
              <div className="space-y-1">
                <label className="text-label text-fg-3">每主轮次最大委派数</label>
                <Input
                  type="number"
                  min={1}
                  max={20}
                  value={cfg.maxCallsPerTurn}
                  onChange={(e) =>
                    setCfg({
                      ...cfg,
                      maxCallsPerTurn: Math.max(1, Math.min(20, Number(e.target.value) || 4)),
                    })
                  }
                />
              </div>
              <div className="space-y-1">
                <label className="text-label text-fg-3">单次并行目标上限</label>
                <Input
                  type="number"
                  min={1}
                  max={4}
                  value={cfg.maxConcurrentTargets}
                  onChange={(e) =>
                    setCfg({
                      ...cfg,
                      maxConcurrentTargets: Math.max(1, Math.min(4, Number(e.target.value) || 3)),
                    })
                  }
                />
              </div>
              <div className="space-y-1">
                <label className="text-label text-fg-3">默认超时（秒）</label>
                <Input
                  type="number"
                  min={30}
                  max={600}
                  value={cfg.defaultTimeoutSec}
                  onChange={(e) =>
                    setCfg({
                      ...cfg,
                      defaultTimeoutSec: Math.max(30, Math.min(600, Number(e.target.value) || 180)),
                    })
                  }
                />
              </div>
              <div className="space-y-1">
                <label className="text-label text-fg-3">子代理不活动超时（秒）</label>
                <Input
                  type="number"
                  min={120}
                  max={3600}
                  value={cfg.defaultInactivityTimeoutSec}
                  onChange={(e) =>
                    setCfg({
                      ...cfg,
                      defaultInactivityTimeoutSec: Math.max(
                        120,
                        Math.min(3600, Number(e.target.value) || 600),
                      ),
                    })
                  }
                />
              </div>
              <div className="space-y-1">
                <label className="text-label text-fg-3">自动唤醒连环轮次上限</label>
                <Input
                  type="number"
                  min={1}
                  max={50}
                  value={cfg.maxAutoWakeTurns}
                  onChange={(e) =>
                    setCfg({
                      ...cfg,
                      maxAutoWakeTurns: Math.max(1, Math.min(50, Number(e.target.value) || 8)),
                    })
                  }
                />
              </div>
              <div className="space-y-1">
                <label className="text-label text-fg-3">Claude Worker 单次预算 ($)</label>
                <Input
                  type="number"
                  step="0.1"
                  min={0.05}
                  max={20}
                  value={cfg.claudeWorkerMaxBudgetUsd}
                  onChange={(e) =>
                    setCfg({
                      ...cfg,
                      claudeWorkerMaxBudgetUsd: Math.max(
                        0.05,
                        Math.min(20, Number(e.target.value) || 0.5),
                      ),
                    })
                  }
                />
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2 border-t border-line pt-3 text-meta text-fg-4">
              <Badge>
                <Lock className="h-3 w-3" />
                最大深度锁: {cfg.maxDepth}
              </Badge>
              <Badge>
                <Shield className="h-3 w-3" />
                会话链防环 + 每实例 Token 鉴权
              </Badge>
            </div>
          </Card>

          {/* 伙伴白名单与角色描述 */}
          <div className="space-y-3">
            <h3 className="text-label font-semibold uppercase tracking-wide text-fg-4">
              可被咨询的伙伴 Agent 白名单
            </h3>
            {AGENT_KINDS.map((kind) => {
              const info = agents.find((a) => a.kind === kind);
              const partner = cfg.partners[kind] ?? {
                enabled: true,
                defaultModel: null,
                roleDescription: "",
              };
              return (
                <Card key={kind} padded className="space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <AgentBadge kind={kind} size="md" />
                      <span className="text-lead font-semibold text-fg">
                        {AGENT_META[kind].label}
                      </span>
                      {info?.available ? (
                        <Badge tone="ok">
                          <CheckCircle2 className="h-3 w-3" />
                          已安装
                        </Badge>
                      ) : (
                        <Badge tone="warn">未检测到</Badge>
                      )}
                    </div>
                    <Checkbox
                      checked={partner.enabled}
                      onChange={(checked) => updatePartner(kind, { enabled: checked })}
                    >
                      允许作为咨询目标
                    </Checkbox>
                  </div>

                  <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                    <div className="space-y-1">
                      <label className="text-label text-fg-3">默认模型（可选，留空跟随 CLI 默认）</label>
                      <Input
                        value={partner.defaultModel ?? ""}
                        onChange={(e) =>
                          updatePartner(kind, { defaultModel: e.target.value || null })
                        }
                        placeholder="留空使用该 CLI 默认模型"
                      />
                    </div>
                    <div className="space-y-1">
                      <label className="text-label text-fg-3">一行用途描述（展示给主 Agent 选人）</label>
                      <Input
                        value={partner.roleDescription}
                        onChange={(e) => updatePartner(kind, { roleDescription: e.target.value })}
                        placeholder="例如：严格代码审查与边界单测"
                      />
                    </div>
                  </div>
                </Card>
              );
            })}
          </div>
        </>
      )}
    </div>
  );
}
