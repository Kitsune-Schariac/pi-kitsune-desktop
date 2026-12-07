import { useMemo, type CSSProperties, type ReactNode } from "react";
import { Bell, BellOff, Lock, Network, Play, Repeat, Square, Trash2, X } from "lucide-react";
import { normalizeCwdForCompare } from "../../lib/bridge";
import type { RoomMeta } from "../../lib/room";
import { useSessionStore } from "../../store/session";
import { EMPTY_SUBAGENT_IDS, useBridgeStore } from "../../store/bridge";
import { useRoomsStore } from "../../store/rooms";

// 收纳卡片底部: 原来会话头 / 群聊头上的状态与操作搬到这里, 逻辑、文案、notify 提示一字未改。
// 两段: 提示行 (写租约、继续运行、停止全部子代理, 按条件出现) + 底栏一行 (开关 + 关闭会话 / 删除群聊)。
// .stg + --i 让它们跟在页签条、正文之后错峰淡入 (index.css .dock-pnl .stg)。

const ALERT_STAGE = { "--i": 2 } as CSSProperties;
const FOOT_STAGE = { "--i": 3 } as CSSProperties;

/** 底栏小号开关: 原型的 .sw / .tg。ui/Switch 是 20×36 的设置页尺寸, 放进 32px 高的底栏显得笨重 */
function DockSwitch({
  on,
  onClick,
  icon,
  label,
  title,
  extra,
}: {
  on: boolean;
  onClick: () => void;
  icon: ReactNode;
  label: string;
  title: string;
  extra?: ReactNode;
}) {
  return (
    <button type="button" role="switch" aria-checked={on} onClick={onClick} title={title} className="dock-sw">
      {icon}
      <span>{label}</span>
      {extra}
      <span className="dock-tg" aria-hidden />
    </button>
  );
}

function useWriteLease(cwd: string | undefined) {
  const writeLeases = useBridgeStore((s) => s.writeLeases);
  return useMemo(() => {
    const key = normalizeCwdForCompare(cwd);
    if (!key) return null;
    return writeLeases.find((l) => normalizeCwdForCompare(l.cwd) === key || l.normCwd === key) ?? null;
  }, [cwd, writeLeases]);
}

/** 单聊: 写租约 / 继续运行 / 停止全部子代理 + 桥接、自动唤醒、关闭会话 */
export function SessionDockFooter() {
  const active = useSessionStore((s) =>
    s.activeSessionId ? s.sessions[s.activeSessionId] : null,
  );
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const stopSession = useSessionStore((s) => s.stopSession);
  const notify = useSessionStore((s) => s.notify);
  const sessionBridgeMap = useBridgeStore((s) => s.sessionBridgeEnabled);
  const bridgeConfig = useBridgeStore((s) => s.config);
  const setSessionBridgeEnabled = useBridgeStore((s) => s.setSessionBridgeEnabled);
  const subagentsById = useBridgeStore((s) => s.subagentsById);
  const ownerSubagentIds = useBridgeStore((s) =>
    activeSessionId ? (s.subagentIdsByOwner[activeSessionId] ?? EMPTY_SUBAGENT_IDS) : EMPTY_SUBAGENT_IDS,
  );
  const wakeupState = useBridgeStore((s) =>
    activeSessionId ? (s.wakeupByOwner[activeSessionId] ?? null) : null,
  );
  const setParentAutoWake = useBridgeStore((s) => s.setParentAutoWake);
  const resumeParentAutoWake = useBridgeStore((s) => s.resumeParentAutoWake);
  const stopAllSubagents = useBridgeStore((s) => s.stopAllSubagents);
  const activeWriteLease = useWriteLease(active?.cwd);

  const activeSubagentCount = useMemo(() => {
    let count = 0;
    for (const id of ownerSubagentIds) {
      const s = subagentsById[id];
      if (s && (s.status === "running" || s.status === "waiting_approval")) {
        count += 1;
      }
    }
    return count;
  }, [ownerSubagentIds, subagentsById]);

  const bridgeOn = activeSessionId
    ? sessionBridgeMap[activeSessionId] ?? bridgeConfig?.enabled ?? false
    : false;
  const timingHint = active?.agentKind === "pi" ? "下轮生效" : "新会话生效";
  const autoWakeOn = wakeupState ? wakeupState.autoWakeEnabled : true;
  const showWakeControls = Boolean(
    activeSessionId &&
      (ownerSubagentIds.length > 0 ||
        (wakeupState && (wakeupState.pendingInboxCount > 0 || wakeupState.circuitBroken || wakeupState.userDisabled))),
  );
  // 与顶行入口的「需处理」状态同一判据 (StageHead 里再算一次, 两处都是对同一 store 的纯读取)
  const showResumeWake = Boolean(
    wakeupState &&
      (wakeupState.circuitBroken || (wakeupState.pausedByAbort && wakeupState.pendingInboxCount > 0)),
  );

  const toggleBridge = async () => {
    if (!activeSessionId || !active) return;
    const next = !bridgeOn;
    try {
      const res = await setSessionBridgeEnabled(activeSessionId, next);
      notify(
        res.effectiveTiming === "next_turn"
          ? `跨 Agent 桥接已${res.enabled ? "开启" : "关闭"}（下轮立即生效）`
          : `跨 Agent 桥接状态已标记为${res.enabled ? "开启" : "关闭"}（${active.agentKind.toUpperCase()} 需在新建会话时生效；可在「设置 → 跨 Agent 协作」调整全局默认）`,
        "info",
      );
    } catch (e) {
      notify(`切换桥接状态失败: ${String(e)}`, "error");
    }
  };

  const handleToggleAutoWake = async () => {
    if (!activeSessionId) return;
    try {
      const snap = await setParentAutoWake(activeSessionId, !autoWakeOn);
      notify(
        snap.autoWakeEnabled
          ? "子代理结果自动唤醒已开启"
          : "子代理结果自动唤醒已暂停（结果暂存收件箱，可随时手动恢复）",
        "info",
      );
    } catch (e) {
      notify(`切换自动唤醒失败: ${String(e)}`, "error");
    }
  };

  const handleResumeAutoWake = async () => {
    if (!activeSessionId) return;
    try {
      await resumeParentAutoWake(activeSessionId);
      notify("已复位自动唤醒并投递待处理子代理通知", "info");
    } catch (e) {
      notify(`恢复自动唤醒失败: ${String(e)}`, "error");
    }
  };

  const handleStopAllSubagents = async () => {
    if (!activeSessionId) return;
    try {
      const count = await stopAllSubagents(activeSessionId);
      notify(`已停止 ${count} 个活跃子代理`, "info");
    } catch (e) {
      notify(`停止全部子代理失败: ${String(e)}`, "error");
    }
  };

  if (!active) return null;
  const pending = wakeupState?.pendingInboxCount ?? 0;

  return (
    <>
      {(activeWriteLease || showResumeWake || activeSubagentCount > 0) && (
        <div className="dock-alert stg" style={ALERT_STAGE}>
          {activeWriteLease && (
            <span
              className="dock-note warn"
              title={`当前目录写租约持有人：${activeWriteLease.holder.label}（同一目录禁止并发写，不同 Git Worktree 可并行）`}
            >
              <Lock className="h-[13px] w-[13px] shrink-0" />
              <span className="truncate">写租约: {activeWriteLease.holder.label}</span>
            </span>
          )}
          {showResumeWake && (
            <button
              type="button"
              onClick={() => void handleResumeAutoWake()}
              className="dock-act warn"
              title={
                wakeupState?.circuitBroken
                  ? `已触发连续自动唤醒熔断 (${wakeupState.consecutiveAutoWakes}/${wakeupState.maxAutoWakeTurns})，点击恢复并继续运行`
                  : `待处理子代理通知 (${pending})，点击继续运行`
              }
            >
              <Play className="h-3 w-3 fill-current" />
              <span>继续运行</span>
              {pending > 0 && <span className="tabular-nums">{pending}</span>}
            </button>
          )}
          {activeSubagentCount > 0 && (
            <button type="button" onClick={() => void handleStopAllSubagents()} className="dock-act err">
              <Square className="h-3 w-3 fill-current" />
              停止全部子代理 ({activeSubagentCount})
            </button>
          )}
        </div>
      )}

      <footer className="dock-foot stg" style={FOOT_STAGE}>
        <DockSwitch
          on={bridgeOn}
          onClick={() => void toggleBridge()}
          icon={<Network className="h-[14px] w-[14px] shrink-0" />}
          label="桥接"
          title={`跨 Agent 自主桥接：${bridgeOn ? "已开启" : "未开启"}（${timingHint}）`}
        />
        {showWakeControls && (
          <DockSwitch
            on={autoWakeOn}
            onClick={() => void handleToggleAutoWake()}
            icon={
              autoWakeOn ? (
                <Bell className="h-[14px] w-[14px] shrink-0" />
              ) : (
                <BellOff className="h-[14px] w-[14px] shrink-0 text-warn" />
              )
            }
            label={autoWakeOn ? "自动唤醒" : "唤醒已停"}
            title={
              autoWakeOn
                ? "子代理异步回执自动唤醒主 Agent（点击可暂停）"
                : "已暂停自动唤醒主 Agent，子代理结果将在收件箱排队"
            }
            extra={
              pending > 0 && !showResumeWake ? (
                <span className="dock-count tabular-nums">{pending}</span>
              ) : null
            }
          />
        )}
        <button
          type="button"
          onClick={() => {
            if (activeSessionId) stopSession(activeSessionId);
          }}
          className="dock-sw end"
        >
          <X className="h-[14px] w-[14px] shrink-0" />
          关闭会话
        </button>
      </footer>
    </>
  );
}

/** 群聊: 写租约 + 自动接力、删除群聊 */
export function RoomDockFooter({ meta }: { meta: RoomMeta }) {
  const updateRoomMeta = useRoomsStore((s) => s.updateRoomMeta);
  const deleteRoom = useRoomsStore((s) => s.deleteRoom);
  const activeWriteLease = useWriteLease(meta.cwd);

  return (
    <>
      {activeWriteLease && (
        <div className="dock-alert stg" style={ALERT_STAGE}>
          <span className="dock-note warn" title={`当前工作区写租约持有人：${activeWriteLease.holder.label}`}>
            <Lock className="h-[13px] w-[13px] shrink-0" />
            <span className="truncate">写租约: {activeWriteLease.holder.label}</span>
          </span>
        </div>
      )}
      <footer className="dock-foot stg" style={FOOT_STAGE}>
        <DockSwitch
          on={meta.routing.autoRelay}
          onClick={() =>
            void updateRoomMeta(meta.roomId, {
              routing: { ...meta.routing, autoRelay: !meta.routing.autoRelay },
            })
          }
          icon={<Repeat className="h-[14px] w-[14px] shrink-0" />}
          label="自动接力"
          title={`自动接力：${meta.routing.autoRelay ? "开" : "关"}`}
        />
        <button type="button" onClick={() => void deleteRoom(meta.roomId)} className="dock-sw end err">
          <Trash2 className="h-[14px] w-[14px] shrink-0" />
          删除群聊
        </button>
      </footer>
    </>
  );
}
