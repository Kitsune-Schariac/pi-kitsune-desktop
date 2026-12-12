import { useEffect, useState } from "react";
import { useSessionStore } from "./store/session";
import { useProjectsStore } from "./store/projects";
import { Timeline } from "./components/timeline/Timeline";
import { InputBar } from "./components/InputBar";
import { ChaosLoader } from "./components/ChaosLoader";
import { Rail } from "./components/shell/Rail";
import { SessionPane } from "./components/shell/SessionPane";
import { StageHead } from "./components/shell/StageHead";
import { Inspector } from "./components/shell/Inspector";
import { WindowControls } from "./components/shell/WindowControls";
import { RoomStageHead } from "./components/rooms/RoomStageHead";
import { RoomTimeline } from "./components/rooms/RoomTimeline";
import { RoomInputBar } from "./components/rooms/RoomInputBar";
import { SettingsWindow, type SettingsSection } from "./components/settings/SettingsWindow";
import { SkillsPanel } from "./components/panels/SkillsPanel";
import { PackagesPanel } from "./components/panels/PackagesPanel";
import { NotificationToasts } from "./components/UiRequestModal";
import { PermissionRequestModal } from "./components/PermissionRequestModal";
import { FileViewer } from "./components/FileViewer";
import { useThemeStore } from "./store/theme";
import { useAgentsStore } from "./store/agents";
import { useBridgeStore } from "./store/bridge";
import { useRoomsStore } from "./store/rooms";
import { useGitStore } from "./store/git";
import { useFleetStore } from "./store/fleet";
import { useUiStore } from "./store/ui";
import { PanelRightClose } from "lucide-react";

export type PanelKind = "skills" | "packages" | "settings" | null;

export default function App() {
  const activeSessionId = useSessionStore((s) => s.activeSessionId);
  const sessions = useSessionStore((s) => s.sessions);
  const active = activeSessionId ? sessions[activeSessionId] : null;
  const activeRoomId = useRoomsStore((s) => s.activeRoomId);
  const activeRoom = useRoomsStore((s) =>
    s.activeRoomId ? s.metaById[s.activeRoomId] ?? null : null,
  );
  const isSwitching = useSessionStore((s) => s.isSwitching);
  const loadProjects = useProjectsStore((s) => s.loadProjects);
  const respondPermission = useSessionStore((s) => s.respondPermission);
  const notifications = useSessionStore((s) => s.notifications);
  const dismissNotification = useSessionStore((s) => s.dismissNotification);
  const inspectorOpen = useUiStore((s) => s.inspectorOpen);
  const [compact, setCompact] = useState(() => window.innerWidth < 1280);
  useEffect(() => {
    const update = () => setCompact(window.innerWidth < 1280);
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, []);
  // 自动让位不覆盖保存的侧栏偏好。
  const yieldPane = compact && inspectorOpen && Boolean(active || activeRoom);
  const clearStep = useUiStore((s) => s.clearStep);
  const setInspectorTab = useUiStore((s) => s.setInspectorTab);
  const setInspectorOpen = useUiStore((s) => s.setInspectorOpen);

  // cwd 用单 selector 取字符串: sessions map 随消息流频繁变, cwd 不变则不重渲染
  const sessionCwd = useSessionStore((s) => {
    const id = s.activeSessionId;
    return id ? s.sessions[id]?.cwd : undefined;
  });
  const cwd = activeRoom?.cwd ?? sessionCwd;
  const loadGitStatus = useGitStore((s) => s.loadStatus);

  // 浮层路由: 抽屉 (Skill/Package) 与设置窗共用单一 state; 设置窗记目标分区 (Rail 快捷入口)
  const [panel, setPanel] = useState<PanelKind>(null);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("theme");
  // 空状态: 项目选择器的选中值 (InputBar 发送时自动建会话用)
  const [creating, setCreating] = useState(false);
  const [emptyProject, setEmptyProject] = useState("");
  // 悬浮输入卡高度: 动态撑开消息区底部留白, 避免高输入框遮挡最后一条消息
  const [inputBarH, setInputBarH] = useState(0);

  // 启动即加载侧边栏数据、本机 Agent 运行时探测、桥接全局配置与群聊列表
  useEffect(() => {
    loadProjects();
    useThemeStore.getState().init();
    void useAgentsStore.getState().loadAgents();
    void useBridgeStore.getState().loadConfig();
    void useBridgeStore.getState().refreshWriteLeases();
    void useRoomsStore.getState().loadRooms();
  }, [loadProjects]);

  // 舰队初始快照: App 挂载拉一次 runs (后台 run 在 GUI 重启后仍可被发现, 检查器页签徽标用)
  useEffect(() => {
    void useFleetStore.getState().refresh();
  }, []);

  // 切会话或切群聊清空检查器选中步 (选中 id 是 ChatEntry.id, 跨会话/房间无意义)
  useEffect(() => {
    clearStep();
  }, [activeSessionId, activeRoomId, clearStep]);

  // ToolCallCard / 后台任务联动 → fleet store panelRequest 递增 → 展开收纳卡片的「代理」页签 (程序触发, 不抢焦点)
  const fleetPanelRequest = useFleetStore((s) => s.panelRequest);
  useEffect(() => {
    if (fleetPanelRequest > 0) {
      setInspectorTab("agents");
      setInspectorOpen(true);
    }
  }, [fleetPanelRequest, setInspectorTab, setInspectorOpen]);

  const streaming = active?.isStreaming ?? false;
  // Git 状态拉取: cwd 变化拉一次 (检查器 Git 页签徽标与文件树状态常驻显示需要 status)
  useEffect(() => {
    if (cwd && !streaming) void loadGitStatus(cwd);
  }, [cwd, streaming, loadGitStatus]);

  /** Rail 的统计/桌宠/设置入口: 打开设置窗并定位分区 */
  const openSettings = (section: SettingsSection) => {
    setSettingsSection(section);
    setPanel("settings");
  };

  return (
    <>
      {/* 外壳 (框架 C): 图标轨 | 会话列表 | 主区; 原独立标题栏并进各列 48px 顶行 (都可拖动窗口),
          窗口三键是压在所有覆盖层之上的独立一层; 检查器收进主区右上角的收纳卡片 */}
      <div id="app-root" className="fixed inset-0 z-10 flex overflow-hidden text-fg">
        <Rail yieldPane={yieldPane} onOpenPanel={setPanel} onOpenSettings={openSettings} />
        <SessionPane yieldPane={yieldPane} />
        {/* 主区: 底色用 --bg; data-dock / --dock-w 由收纳卡片写入, 驱动让位与通知条位移 */}
        <main className="relative flex min-w-0 flex-1 flex-col bg-bg">
          {activeRoom ? (
            <>
              <RoomStageHead meta={activeRoom} />
              <RoomTimeline meta={activeRoom} inputBarH={inputBarH} />
              <RoomInputBar meta={activeRoom} onHeightChange={setInputBarH} />
            </>
          ) : isSwitching && !creating ? (
            <>
              {/* 切换中 / 空状态也要有顶行: 窗口靠它拖动 */}
              <div className="top-row" data-tauri-drag-region="deep" />
              <div className="flex flex-1 items-center justify-center">
                <ChaosLoader />
              </div>
            </>
          ) : active ? (
            <>
              <StageHead />
              {/* 错误提示放头部下方: 悬浮输入框会盖住底部区域, 放底部看不见 */}
              {active.error && (
                <div className="shrink-0 bg-[color-mix(in_srgb,var(--err)_8%,var(--bg))] px-5 py-2 text-body text-err">
                  {active.error}
                </div>
              )}
              <Timeline inputBarH={inputBarH} />
            </>
          ) : (
            <div className="top-row" data-tauri-drag-region="deep" />
          )}
          {/* 首页新建会话期间保留输入框与草稿。 */}
          {!activeRoom && (!isSwitching || creating) && (
            <InputBar
              creating={creating}
              onCreatingChange={setCreating}
              emptyProject={emptyProject}
              onEmptyProjectChange={setEmptyProject}
              onHeightChange={setInputBarH}
              onOpenPanel={setPanel}
            />
          )}
          {/* 扩展 notify 通知条: 挂进主区右上 (顶行下方), 卡片展开时整体让到卡片左边 —
              详情与合并规则见 NotificationToasts */}
          {notifications.length > 0 && (
            <NotificationToasts notifications={notifications} onDismiss={dismissNotification} />
          )}
          {/* 收纳卡片: 有活动会话或群聊才挂 (外壳常驻, 页签内容只在展开时挂载) */}
          {(active || activeRoom) && <Inspector />}
        </main>

        {/* 设置视图与 Skill / Package 抽屉: absolute inset-0 盖住整个外壳。窗口三键是更高一层,
            所以覆盖层不用再避开顶部; 约束改为: 覆盖层的标题行右侧留出 140px 给三键,
            且标题行带 data-tauri-drag-region="deep", 打开设置时窗口照样能拖 */}
        {/* 设置: 全屏视图 (与抽屉并存, 不冲突); initialSection 供 Rail 快捷入口定位 */}
        {panel === "settings" && (
          <SettingsWindow onClose={() => setPanel(null)} initialSection={settingsSection} />
        )}

        {/* Skill / Package 抽屉: settings 走全屏视图, 不进抽屉, 否则多出空白抽屉 */}
        {(panel === "skills" || panel === "packages") && (
          <div className="absolute inset-0 z-40 flex justify-end bg-black/10">
            <div className="flex h-full w-[380px] flex-col bg-pane shadow-lg view-in-soft">
              <div className="bar justify-between pl-5 pr-[140px]" data-tauri-drag-region="deep">
                <span className="text-lead font-semibold text-fg">
                  {panel === "skills" ? "Skill 管理" : "pi Package"}
                </span>
                {/* 收起图标而不是 X: 这一行右侧紧挨窗口三键, 两个 X 并排容易把关抽屉点成关窗 */}
                <button
                  onClick={() => setPanel(null)}
                  className="grid h-8 w-8 place-items-center rounded-md text-fg-4 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
                  title="收起"
                  aria-label="收起"
                >
                  <PanelRightClose className="h-4 w-4" />
                </button>
              </div>
              <div className="flex-1 overflow-y-auto">
                {panel === "skills" && <SkillsPanel />}
                {panel === "packages" && <PackagesPanel />}
              </div>
            </div>
          </div>
        )}

        {/* 统一工具权限审批弹窗 (Claude Code / ACP 共用, FIFO; 引导提问已统一迁入输入卡上方 GuidedPromptCard) */}
        {active && active.permissionRequests.length > 0 && (
          <PermissionRequestModal
            request={active.permissionRequests[0]}
            onAllow={(id, optionId) => void respondPermission(activeSessionId!, id, true, { optionId })}
            onDeny={(id) => void respondPermission(activeSessionId!, id, false)}
          />
        )}

        {/* 窗口三键 (z-60): 压在设置窗、抽屉、弹窗之上; 文件查看器 (z-70) 仍盖住它, 与改前一致 */}
        <WindowControls />

        {/* 程序内文件查看器: 会话里点开的文本文件, 由 ui.viewer 驱动 */}
        <FileViewer />
      </div>
    </>
  );
}
