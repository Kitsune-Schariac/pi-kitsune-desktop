import { shortThinkingLabel } from "../store/agentModels";
import { EmptyState } from "./EmptyState";
import { open as chooseDirectory } from "@tauri-apps/plugin-dialog";
import { useLayoutEffect, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useSessionStore } from "../store/session";
import { useProjectsStore } from "../store/projects";
import { useAgentsStore } from "../store/agents";
import { useBridgeStore } from "../store/bridge";
import type { ModelInfo } from "../store/session";
import { AGENT_META, PI_CAPABILITIES, PERMISSION_MODE_LABELS, type AgentKind } from "../lib/agent";
import {
  Send, Square, Paperclip, X, ChevronDown, Cpu, Brain, Shield, Loader2,
  ArrowUp, ArrowDown, Clock, DollarSign, Gauge, Database, FolderGit2, Slash, FilePlus2, Lock,
} from "lucide-react";
import { AgentBadge } from "./AgentBadge";
import { QueueIndicator } from "./QueueIndicator";
import { TodoPlanCard } from "./composer/TodoPlanCard";
import { GuidedPromptCard } from "./composer/GuidedPromptCard";
import {
  attachmentsToRefs, buildRefsParts, refIcon, refMetaText, type Attachment, type Ref,
} from "../lib/refs";
import { cacheHitRate as cacheHit } from "../lib/cacheHit";
import type { PaletteCommand } from "../lib/commands";
import type { PathRef } from "../lib/refs";
import { RefsPopup } from "./refs/RefsPopup";
import { MentionPopup, type MentionPopupHandle } from "./refs/MentionPopup";
import { CommandPalette, type CommandPaletteHandle } from "./CommandPalette";

// 紧凑下拉 (provider/model/thinking 共用)
function MiniSelect({ label, icon: Icon, value, options, onChange, disabled, openRef }: {
  label: string;
  icon: typeof Cpu;
  value: string;
  options: string[];
  onChange: (v: string) => void;
  disabled?: boolean;
  // /model /thinking 命令的展开入口: 外部持有函数 ref, 调用即展开下拉
  openRef?: React.MutableRefObject<(() => void) | null>;
}) {
  const [openSel, setOpenSel] = useState(false);
  // 同步最新展开函数, 卸载时置空防悬挂调用
  useEffect(() => {
    if (openRef) openRef.current = () => setOpenSel(true);
    return () => { if (openRef) openRef.current = null; };
  }, [openRef]);
  return (
    <div className="relative">
      <button
        onClick={() => setOpenSel(!openSel)}
        disabled={disabled}
        aria-expanded={openSel}
        className="composer-opt-chip"
        title={label}
      >
        <Icon className="h-[14px] w-[14px]" />
        <span className="composer-meta-label max-w-[90px] truncate">{shortThinkingLabel(value)}</span>
        <ChevronDown className="cv h-3 w-3" />
      </button>
      {openSel && (
        <div className="popover absolute bottom-full right-0 z-50 mb-2 max-h-64 min-w-[140px] overflow-auto p-1 view-in-soft">
          {options.map((opt) => (
            <button
              key={opt}
              onClick={() => { onChange(opt); setOpenSel(false); }}
              className={`flex h-8 w-full items-center whitespace-nowrap rounded-md px-3 text-left text-body transition duration-fast ease-out hover:bg-hover ${
                opt === value ? "font-medium text-fg" : "text-fg-2"
              }`}
            >
              {shortThinkingLabel(opt)}
            </button>
          ))}
          {options.length === 0 && (
            <div className="px-3 py-2 text-label text-fg-4">无选项</div>
          )}
        </div>
      )}
    </div>
  );
}

// 模型选择 (provider + model 合并为一个控件, 对齐设计稿 model-select):
// 按钮上同时显示 provider 与 model; 弹层顶部 provider chips 横排, 下方列当前 provider 的模型。
// 切 provider = 选中该 provider 的第一个模型; 点模型 = 切模型。openRef 供 /model 命令展开。
function ModelPicker({
  provider,
  model,
  models,
  onPick,
  disabled,
  openRef,
}: {
  provider: string;
  model: ModelInfo | null;
  /** 全部可选模型 (含 provider 字段), 组件内按 provider 分组 */
  models: ModelInfo[];
  onPick: (provider: string, modelId: string) => void;
  disabled?: boolean;
  openRef?: React.MutableRefObject<(() => void) | null>;
}) {
  const [openSel, setOpenSel] = useState(false);
  useEffect(() => {
    if (openRef) openRef.current = () => setOpenSel(true);
    return () => { if (openRef) openRef.current = null; };
  }, [openRef]);

  // 按 provider 分组 (保持出现顺序)
  const groups = useMemo(() => {
    const map = new Map<string, ModelInfo[]>();
    for (const m of models) {
      if (!map.has(m.provider)) map.set(m.provider, []);
      map.get(m.provider)!.push(m);
    }
    return [...map.entries()];
  }, [models]);
  const providerList = groups.map(([p]) => p);

  return (
    <div className="relative">
      <button
        onClick={() => setOpenSel(!openSel)}
        disabled={disabled}
        aria-expanded={openSel}
        className="composer-opt-chip"
        title="切换模型与供应商"
      >
        <Cpu className="h-[14px] w-[14px]" />
        {model ? (
          <span className="composer-meta-label max-w-[150px] truncate">{model.name}</span>
        ) : (
          <span className="composer-meta-label text-fg-4">选择模型</span>
        )}
        <ChevronDown className="cv h-3 w-3" />
      </button>
      {openSel && (
        <div className="popover absolute bottom-full right-0 z-50 mb-2 w-80 overflow-hidden view-in-soft">
          {/* provider chips 横排 (多时区内滚动, 不撑爆弹层) */}
          {providerList.length > 0 && (
            <div className="flex flex-wrap gap-1 border-b border-line p-2">
              {providerList.map((p) => (
                <button
                  key={p}
                  onClick={() => {
                    const first = groups.find(([pp]) => pp === p)?.[1]?.[0];
                    if (first) onPick(p, first.id);
                  }}
                  className={`h-6 rounded-full px-3 text-label transition duration-fast ease-out ${
                    p === provider
                      ? "bg-accent text-on-accent"
                      : "bg-fg/[0.045] text-fg-2 hover:text-fg"
                  }`}
                >
                  {p}
                </button>
              ))}
            </div>
          )}
          {/* 当前 provider 的模型列表 */}
          <div className="max-h-64 overflow-auto p-1">
            {(groups.find(([p]) => p === provider)?.[1] ?? []).map((m) => (
              <button
                key={m.id}
                onClick={() => { onPick(provider, m.id); setOpenSel(false); }}
                className={`flex h-8 w-full items-center truncate rounded-md px-3 text-left text-body transition duration-fast ease-out hover:bg-hover ${
                  model?.id === m.id ? "font-medium text-fg" : "text-fg-2"
                }`}
              >
                {m.name}
              </button>
            ))}
            {(groups.find(([p]) => p === provider)?.[1] ?? []).length === 0 && (
              <div className="px-3 py-2 text-label text-fg-4">无可用模型</div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

// textarea 自动增高的最大高度: 12 行 × 行高 20px + 垂直 padding 16px
const TEXTAREA_MAX_HEIGHT = 12 * 20 + 16;
// 上下文圆环周长 (r = 6)
const CTX_RING_C = 2 * Math.PI * 6;

export function InputBar({
  creating,
  onCreatingChange,
  emptyProject,
  onEmptyProjectChange,
  onHeightChange,
  onOpenPanel,
}: {
  creating: boolean;
  onCreatingChange: (creating: boolean) => void;
  emptyProject: string;
  // 空状态项目 chip 的切换回调 (仅无活跃会话时显示该 chip)
  onEmptyProjectChange?: (p: string) => void;
  // 卡片实际高度变化时回调 (App 据此调整消息区底部留白, 避免高输入框遮挡消息)
  onHeightChange?: (h: number) => void;
  // /skills /packages 本地命令: 打开 App 级右侧面板
  onOpenPanel?: (kind: "skills" | "packages") => void;
}) {
  const [text, setText] = useState("");
  const [refs, setRefs] = useState<Ref[]>([]);
  /** 场景 2a：通过 @伙伴 选中的显式只读召唤目标，提交时走 summon_agent 而不打断主会话 */
  const [summonTarget, setSummonTarget] = useState<AgentKind | null>(null);
  const [ctxOpen, setCtxOpen] = useState(false);
  // 空状态项目 chip 的弹层开合 (切项目后自动收起)
  const [projectOpen, setProjectOpen] = useState(false);
  const [preview, setPreview] = useState<{ ref: Ref; content: string | null; loading: boolean } | null>(null);
  const [hint, setHint] = useState<string | null>(null);
  const showHint = (msg: string) => { setHint(msg); setTimeout(() => setHint(null), 2500); };
  // 系统文件拖进窗口时为 true: 输入卡盖上放置提示层 (拖放落在窗口任意位置都并入引用)
  const [dragOver, setDragOver] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const homeTop = useRef<number | null>(null);
  const cardRef = useRef<HTMLDivElement>(null);
  const projectWrapRef = useRef<HTMLDivElement>(null);
  const refsWrapRef = useRef<HTMLDivElement>(null);
  const commandBtnRef = useRef<HTMLButtonElement>(null);
  const popupWrapRef = useRef<HTMLDivElement>(null);
  // 记录由「命令」按钮自动插入的 "/" 区间: 再次点击关闭且未继续输入时原样撤销
  const slashInsertRef = useRef<{ start: number; end: number; inserted: string } | null>(null);

  // --- @引用 / /命令 触发状态机 ---
  // popup: 当前打开的弹层 (mention=@ 引用, command=/ 命令) 与查询词
  // triggerPosRef: 触发符在 text 里的位置 (删改/光标离开时失效)
  // dismissedRef: Esc 防抖记录 (触发词快照, 同一触发词不重弹, 触发词变化自然失效)
  const [popup, setPopup] = useState<{ kind: "mention" | "command"; query: string } | null>(null);
  const triggerPosRef = useRef(-1);
  const dismissedRef = useRef<string | null>(null);
  const mentionRef = useRef<MentionPopupHandle>(null);
  const paletteRef = useRef<CommandPaletteHandle>(null);
  const modelSelectOpen = useRef<(() => void) | null>(null);
  const thinkingSelectOpen = useRef<(() => void) | null>(null);
  // 触发词终结/光标离开时的被动关闭: 不清 Esc 防抖标志 (触发词变了自然失效)
  const closePopup = () => {
    setPopup(null);
    triggerPosRef.current = -1;
    slashInsertRef.current = null;
  };
  // Esc/外部点击关闭: 记录触发词防同一词立刻重弹; 外部点击不抢回焦点
  const dismissPopup = (refocus = true) => {
    if (!popup) return;
    const tr = triggerPosRef.current;
    dismissedRef.current = tr >= 0 ? text.slice(tr, tr + 1 + popup.query.length) : null;
    closePopup();
    if (refocus) textareaRef.current?.focus({ preventScroll: true });
  };

  // 点击外部或按 Esc 关闭输入卡浮层 (项目选择 / 引用 / 命令与 @ 浮层)
  useEffect(() => {
    if (!projectOpen && !ctxOpen && !popup) return;
    const onMouseDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (projectOpen && !projectWrapRef.current?.contains(target)) {
        setProjectOpen(false);
      }
      if (ctxOpen && !refsWrapRef.current?.contains(target)) {
        setCtxOpen(false);
      }
      if (
        popup &&
        !popupWrapRef.current?.contains(target) &&
        !textareaRef.current?.contains(target) &&
        !commandBtnRef.current?.contains(target)
      ) {
        dismissPopup(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (projectOpen) {
        e.preventDefault();
        textareaRef.current?.focus();
        setProjectOpen(false);
      }
      if (ctxOpen) {
        e.preventDefault();
        setCtxOpen(false);
      }
      if (popup && document.activeElement !== textareaRef.current) {
        e.preventDefault();
        dismissPopup(true);
      }
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [projectOpen, ctxOpen, popup, text]);

  // textarea 自动增高: 内容超过 rows 高度时拉高, 上限 12 行 (超出后内部滚动)
  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    if (!text) {
      el.style.height = "";
      return;
    }
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, TEXTAREA_MAX_HEIGHT)}px`;
  }, [text]);

  // 卡片高度变化时上报, 让 App 动态调整消息区底部留白
  useEffect(() => {
    const el = cardRef.current;
    if (!el) return;
    onHeightChange?.(el.offsetHeight);
    const ro = new ResizeObserver(() => onHeightChange?.(el.offsetHeight));
    ro.observe(el);
    return () => ro.disconnect();
  }, [onHeightChange]);

  const activeSessionId = useSessionStore((s) => s.activeSessionId);

  // 只在首页提交时记录起点，窗口缩放和普通切换不触发过渡。
  useLayoutEffect(() => {
    const card = cardRef.current;
    if (!activeSessionId || !card || homeTop.current === null) return;
    const dy = homeTop.current - card.getBoundingClientRect().top;
    homeTop.current = null;
    const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches;
    const motion = card.animate(reduced ? [{ opacity: 0.5 }, { opacity: 1 }] : [
      { transform: "translateY(" + dy + "px)" }, { transform: "translateY(0)" },
    ], { duration: reduced ? 150 : 300, easing: "cubic-bezier(.32,.72,0,1)" });
    textareaRef.current?.focus({ preventScroll: true });
    return () => motion.cancel();
  }, [activeSessionId]);

  useEffect(() => {
    if (projectOpen) {
      const menu = projectWrapRef.current?.querySelector<HTMLElement>(".popover");
      menu?.querySelector<HTMLElement>("button")?.focus({ preventScroll: true });
    }
  }, [projectOpen]);

  // 进入会话或切换会话后收起空状态项目弹层并清除未发出的显式召唤目标
  useEffect(() => {
    if (activeSessionId) setProjectOpen(false);
    setSummonTarget(null);
  }, [activeSessionId]);
  const sessions = useSessionStore((s) => s.sessions);
  const active = activeSessionId ? sessions[activeSessionId] : null;
  const caps = active?.capabilities ?? PI_CAPABILITIES;
  const agents = useAgentsStore((s) => s.agents);
  const lastAgent = useAgentsStore((s) => s.lastAgent);
  const summonPartners = useMemo(
    () => (active ? agents.filter((a) => a.available && a.kind !== active.agentKind) : []),
    [agents, active],
  );
  const isStreaming = active?.isStreaming ?? false;
  // 只看本轮，避免长会话每次流式刷新都扫描完整历史。
  let steps = 0;
  let runningTool = "";
  if (active && isStreaming) {
    for (let i = active.entries.length - 1; i >= 0; i--) {
      const entry = active.entries[i];
      if (entry.role === "user") break;
      if (entry.kind !== "tool") continue;
      steps++;
      if (!runningTool && entry.status === "running") runningTool = entry.toolName ?? "";
    }
  }
  const contextUsage = active?.contextUsage ?? null;
  const turnStats = active?.turnStats ?? null;
  const sampleSpeed = useSessionStore((s) => s.sampleSpeed);
  const currentModel = active?.currentModel ?? null;
  const availableModels = active?.availableModels ?? [];
  const thinkingLevel = active?.thinkingLevel ?? "medium";
  const availableThinkingLevels = active?.availableThinkingLevels ?? ["off"];
  const setModel = useSessionStore((s) => s.setModel);
  const setThinkingLevel = useSessionStore((s) => s.setThinkingLevel);
  const setPermissionMode = useSessionStore((s) => s.setPermissionMode);
  const permissionMode = active?.permissionMode ?? caps.permissionModes[0] ?? null;
  const sendPrompt = useSessionStore((s) => s.sendPrompt);
  const sendSteer = useSessionStore((s) => s.sendSteer);
  const sendFollowUp = useSessionStore((s) => s.sendFollowUp);
  const abort = useSessionStore((s) => s.abort);
  const startSession = useSessionStore((s) => s.startSession);
  const respondUserPrompt = useSessionStore((s) => s.respondUserPrompt);
  const dismissPlan = useSessionStore((s) => s.dismissPlan);
  const projects = useProjectsStore((s) => s.projects);

  const activePlan = active && !active.planDismissed ? active.plan : null;
  const activePrompt = active?.promptRequests[0] ?? null;
  const promptQueueCount = active?.promptRequests.length ?? 0;

  // 空状态项目 chip 的展示名: 项目列表 display_name 优先, 回退路径最后一段
  const emptyProjectDisplay = emptyProject
    ? projects.find((p) => p.path === emptyProject)?.display_name ??
      emptyProject.split(/[\\/]/).filter(Boolean).pop() ??
      emptyProject
    : "选择项目";

  const providers = useMemo(
    () => [...new Set(availableModels.map((m) => m.provider))],
    [availableModels]
  );
  const selProvider = currentModel?.provider ?? providers[0] ?? "";

  // 引用文件: 图片 → base64 (走 pi images 字段); 文本 → 只留路径+元信息 (路径模式, 内容不进上下文)
  // chips 点击预览: 文件类异步读内容 (仅预览用, 不随消息发送); 内联/图像类直接用内存数据
  const openPreview = async (r: Ref) => {
    setPreview({ ref: r, content: null, loading: true });
    if (r.kind === "file" || r.kind === "skill") {
      try {
        const res = await invoke<{ content: string }>("read_file_for_context", { filePath: r.path });
        setPreview({ ref: r, content: res.content, loading: false });
      } catch (e) {
        setPreview({ ref: r, content: `读取失败: ${e}`, loading: false });
      }
    } else if (r.kind === "session" || r.kind === "clipboard-text") {
      setPreview({ ref: r, content: r.content, loading: false });
    } else {
      setPreview({ ref: r, content: null, loading: false });
    }
  };

  // 粘贴/拖入的文件并入引用; 文件夹与读取失败的条目给提示, 不静默丢。
  // 只用稳定的 setter, 拖放监听里拿到的旧闭包照样可用
  const addAttachments = (list: Attachment[]) => {
    const { refs: added, skipped } = attachmentsToRefs(list);
    if (added.length) setRefs((prev) => [...prev, ...added]);
    if (skipped.length) showHint(`已跳过: ${skipped.join("、")}`);
  };

  // 粘贴: 有纯文本就走浏览器默认的文本粘贴 —— Excel/Word 复制会同时带文本和位图, 用户要的是文本;
  // 否则接管: 资源管理器复制的文件由 Rust 读出真实路径, 截图/网页「复制图片」这类位图从事件里取
  const handlePaste = (e: React.ClipboardEvent<HTMLTextAreaElement>) => {
    const dt = e.clipboardData;
    if (dt.getData("text/plain")) return;
    // DataTransfer 只在事件回调的同步阶段可读, 位图必须先取出 File 再进异步流程
    const bitmaps: File[] = [];
    for (const item of Array.from(dt.items)) {
      if (item.kind !== "file" || !item.type.startsWith("image/")) continue;
      const f = item.getAsFile();
      if (f) bitmaps.push(f);
    }
    e.preventDefault();
    void pasteAttachments(bitmaps);
  };

  const pasteAttachments = async (bitmaps: File[]) => {
    try {
      const list = await invoke<Attachment[]>("read_clipboard_attachments");
      // 有文件列表就以它为准: 事件里的位图只是同一批文件的副本, 且拿不到路径
      if (list.length) {
        addAttachments(list);
        return;
      }
    } catch (e) {
      // 剪贴板被别的进程占着等情况: 还有位图就继续用位图, 没有才报错
      if (!bitmaps.length) {
        showHint(String(e));
        return;
      }
    }
    if (!bitmaps.length) return;
    try {
      const images = await Promise.all(
        bitmaps.map((f) => new Promise<{ data: string; mimeType: string }>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve({ data: String(reader.result).split(",")[1] ?? "", mimeType: f.type });
          reader.onerror = () => reject(reader.error);
          reader.readAsDataURL(f);
        })),
      );
      setRefs((prev) => {
        // 连续粘贴多张时标题带序号, chips 才分得清
        let n = prev.filter((r) => r.kind === "clipboard-image").length;
        return [
          ...prev,
          ...images.map((img) => ({ kind: "clipboard-image" as const, title: `粘贴图片 ${++n}`, ...img })),
        ];
      });
    } catch (e) {
      showHint(`读取粘贴的图片失败: ${e}`);
    }
  };

  // 拖入文件走 Tauri 原生拖放事件: wry 在 Windows 上接管了 WebView2 的放置目标, HTML5 drop 收不到
  // 外部文件, 而原生事件直接带真实路径 (路径模式需要)。wry 只对带 CF_HDROP 的拖拽发事件,
  // 页面内的 HTML5 拖拽 (项目排序) 不会误触发。
  // 回调要改组件内的 refs, 只能挂在组件里; disposed 标志兜住 StrictMode 双跑下的异步注册
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | null = null;
    getCurrentWebview()
      .onDragDropEvent((ev) => {
        const p = ev.payload;
        if (p.type === "enter" || p.type === "over") {
          setDragOver(true);
        } else if (p.type === "leave") {
          setDragOver(false);
        } else {
          setDragOver(false);
          if (!p.paths.length) return;
          invoke<Attachment[]>("resolve_attachment_paths", { paths: p.paths })
            .then(addAttachments)
            .catch((e) => showHint(`读取拖入的文件失败: ${e}`));
        }
      })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch((e) => console.error("注册拖放监听失败", e));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, []);

  // 三种发送模式共用组装逻辑: prompt (普通对话) / steer (运行中指导) / followUp (排队后续)
  // steer/followUp 必须已有活跃会话 (队列是会话级状态), 只有 prompt 支持空状态自动建会话
  const handleSend = async (mode: "prompt" | "steer" | "followUp" = "prompt") => {
    // 只带引用不打字也能发 (贴张截图直接回车是粘贴图片最常见的用法)
    if (!text.trim() && refs.length === 0) return;
    if (creating) return;
    let targetId = activeSessionId;
    if (!targetId) {
      if (mode !== "prompt") {
        showHint("请先打开一个会话再发送");
        return;
      }
      if (!emptyProject) {
        setProjectOpen(true);
        return;
      }
      onCreatingChange(true);
      homeTop.current = cardRef.current?.getBoundingClientRect().top ?? null;
      try {
        // await 后闭包中的 activeSessionId 仍为空，首条消息必须绑定返回的 ID。
        targetId = await startSession(emptyProject, { agentKind: lastAgent });
      } catch (e) {
        homeTop.current = null;
        showHint("新建会话失败，请检查项目目录或 Agent 配置");
        return;
      } finally {
        onCreatingChange(false);
      }
    }
    // 组装发送载荷: 路径类引用 → [引用文件: path] 标记段; 内联类 → 标记+内容; 图像 → images 字段
    // 没打字时标记段本身就是正文; 纯图片则补占位文本 —— pi 固定组装成 [text, ...images],
    // openai-completions 适配层不滤空 text 块, 空串会原样发给上游, 部分中转会直接拒掉
    const parts = buildRefsParts(refs);
    const full = (text.trim() + parts.textRefs).trim() || "[图片]";
    // 场景 2a：若用户通过 @伙伴 指定了显式召唤目标，则走只读召唤路径，不污染主会话
    if (summonTarget && activeSessionId) {
      const target = summonTarget;
      setText("");
      setRefs([]);
      setSummonTarget(null);
      try {
        await useBridgeStore.getState().summonAgent(activeSessionId, target, full);
      } catch (e) {
        showHint(`召唤 ${AGENT_META[target]?.label ?? target} 失败: ${String(e)}`);
      }
      textareaRef.current?.focus({ preventScroll: true });
      return;
    }
    const images = parts.images.length ? parts.images : undefined;
    setText("");
    setRefs([]);
    if (mode === "steer") await sendSteer(targetId, full, images);
    else if (mode === "followUp") await sendFollowUp(targetId, full, images);
    else await sendPrompt(targetId, full, images);
    textareaRef.current?.focus({ preventScroll: true });
  };

  // 输入变更: 驱动触发状态机 (词首 @ / / 检测 + 查询词维护 + 被动关闭)
  // 输入变更: 驱动触发状态机 (词首 @ / / 检测 + 查询词维护 + 被动关闭)
  // 组合期 (isComposing) 照常更新弹层: 拼音中间态过滤成空是正确响应, 上屏后自然纠正;
  // 无需守卫——组合期插入的是拼音/汉字不会误触发 @ /, 中文输入法空格选词不上屏,
  // Enter 选字已被 handleKey 的 isComposing 守卫拦截 (不会误发送)
  const handleChange = (e: React.ChangeEvent<HTMLTextAreaElement>) => {
    const t = e.target.value;
    const sel = e.target.selectionStart ?? t.length;
    setText(t);

    // 弹层打开态: 校验触发符仍在且光标未离开触发词; mention 遇空白即终结 (路径含空格选中即变 chip),
    // command 允许空白 (用户输参数) 但换行终结
    if (popup) {
      const tr = triggerPosRef.current;
      const ch = popup.kind === "mention" ? "@" : "/";
      if (tr < 0 || tr >= t.length || t[tr] !== ch || sel <= tr) { closePopup(); return; }
      for (let i = tr + 1; i < sel; i++) {
        if (popup.kind === "mention" ? /\s/.test(t[i]) : t[i] === "\n") { closePopup(); return; }
      }
      setPopup({ kind: popup.kind, query: t.slice(tr + 1, sel) });
      return;
    }

    // 弹层关闭态: 光标前字符是 @ 或 / 且其前为行首/空白 → 触发; 邮箱 (abc@def) 前有字母不触发
    if (sel >= 1 && (t[sel - 1] === "@" || t[sel - 1] === "/")) {
      const prevOk = sel < 2 || /\s/.test(t[sel - 2]);
      if (prevOk) {
        const isCmd = t[sel - 1] === "/";
        // 触发词 = 触发符到词尾: mention 到下一空白, command 到行尾 (参数可含空格)
        let end = sel;
        while (end < t.length && (isCmd ? t[end] !== "\n" : !/\s/.test(t[end]))) end++;
        const triggerWord = t.slice(sel - 1, end);
        // Esc 防抖: 触发词不变时 delete 类输入 (删字回到触发位) 不重弹;
        // insert 类输入 (用户主动重新打字/粘贴) 无条件允许重弹, 避免误拦重新输入 @ 的场景
        // (React 19 的 ChangeEvent.nativeEvent 类型是 Event, 运行时实为 InputEvent, 断言取 inputType)
        const inputType = (e.nativeEvent as InputEvent).inputType;
        if (dismissedRef.current !== triggerWord || inputType?.startsWith("insert")) {
          triggerPosRef.current = sel - 1;
          slashInsertRef.current = null;
          setProjectOpen(false);
          setCtxOpen(false);
          setPopup({ kind: isCmd ? "command" : "mention", query: t.slice(sel, end) });
        }
      }
    }
  };

  // 光标移动后检查是否离开触发词 (键盘移动与鼠标点击共用)
  const handleCursorMove = () => {
    if (!popup) return;
    const el = textareaRef.current;
    const tr = triggerPosRef.current;
    if (!el || tr < 0) return;
    const sel = el.selectionStart;
    const ch = popup.kind === "mention" ? "@" : "/";
    if (sel <= tr || tr >= el.value.length || el.value[tr] !== ch) {
      // 光标离开触发位: 重置防抖, 移回同一触发词允许重弹
      dismissedRef.current = null;
      closePopup();
    }
  };

  // 光标纯移动 (方向键/Home/End) 不触发 onChange: keyUp 后检查光标是否离开触发词
  const handleKeyUp = (e: React.KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight" && e.key !== "Home" && e.key !== "End") return;
    handleCursorMove();
  };

  // @ 选中: 删除触发文本 (触发符到词尾) + 追加 PathRef chip, 与「上下文」按钮同构
  const handlePickMention = (r: PathRef) => {
    const tr = triggerPosRef.current;
    if (tr < 0) { closePopup(); return; }
    let end = tr + 1;
    while (end < text.length && !/\s/.test(text[end])) end++;
    setText(text.slice(0, tr) + text.slice(end));
    // 光标定位回删除点, 便于继续输入
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) { el.focus({ preventScroll: true }); el.setSelectionRange(tr, tr); }
    });
    setRefs((prev) => [...prev, r]);
    dismissedRef.current = null; // 选中是主动操作: 下次 @ 正常重弹
    closePopup();
  };

  // @ 伙伴选中: 删除触发文本并挂载只读召唤目标 chip
  const handlePickPartner = (kind: AgentKind) => {
    const tr = triggerPosRef.current;
    if (tr >= 0) {
      let end = tr + 1;
      while (end < text.length && !/\s/.test(text[end])) end++;
      setText(text.slice(0, tr) + text.slice(end));
      requestAnimationFrame(() => {
        const el = textareaRef.current;
        if (el) { el.focus({ preventScroll: true }); el.setSelectionRange(tr, tr); }
      });
    }
    setSummonTarget(kind);
    dismissedRef.current = null;
    closePopup();
  };

  // / 命令执行: 本地动作调 store / 全局 UI; 透传原样 send_prompt("/name args")
  const handleExecuteCommand = async (cmd: PaletteCommand) => {
    const q = popup?.query ?? "";
    const first = q.split(/\s+/)[0] ?? "";
    // 参数只属于查询词首词对应的命令 (选中其它命令时丢弃, 用户没为它输参)
    const args = first === cmd.name ? q.slice(first.length).trim() : "";
    closePopup();
    dismissedRef.current = null;

    if (cmd.source === "local") {
      const ok = await runLocalCommand(cmd.name);
      if (!ok) return; // 失败: hint 已显示, 保留输入框内容
    } else {
      // 透传: 原样发给 pi 解析执行 (扩展命令立即执行; 技能/模板按 pi 语义展开)
      if (!activeSessionId) {
        showHint("请先打开一个会话再执行命令");
        return;
      }
      await sendPrompt(activeSessionId, "/" + cmd.name + (args ? " " + args : ""));
    }
    setText("");
    textareaRef.current?.focus({ preventScroll: true });
  };

  // 本地白名单执行器: 返回 false = 执行失败 (hint 已提示, 输入框内容保留)
  const runLocalCommand = async (name: string): Promise<boolean> => {
    switch (name) {
      case "new": {
        // 新建会话: 当前项目 (活跃会话 cwd 优先, 空状态用选择器值); 无项目给提示
        const cwd = active?.cwd || emptyProject;
        if (!cwd) { setProjectOpen(true); return false; }
        try { await startSession(cwd, { agentKind: lastAgent }); return true; }
        catch (e) { showHint(`新建会话失败: ${e}`); return false; }
      }
      case "model":
        if (!activeSessionId) { showHint("请先打开一个会话"); return false; }
        modelSelectOpen.current?.();
        return true;
      case "thinking":
        if (!activeSessionId) { showHint("请先打开一个会话"); return false; }
        thinkingSelectOpen.current?.();
        return true;
      case "stop":
        if (!activeSessionId || !isStreaming) { showHint("当前没有运行中的任务"); return false; }
        await abort(activeSessionId);
        return true;
      case "skills":
        onOpenPanel?.("skills");
        return true;
      case "packages":
        onOpenPanel?.("packages");
        return true;
      default:
        return false;
    }
  };

  // 「命令」chip: 再次点击关闭命令面板; 未打开时在光标处插入 "/" 并聚焦进入命令面板态。
  // setText 不触发 textarea onChange, 这里等价位启动触发状态机:
  // 光标前不是行首/空白时补一个空格 (与 handleChange 的触发条件一致), 插入后光标停在 "/" 之后
  const toggleSlashCommand = () => {
    if (popup?.kind === "command") {
      const inserted = slashInsertRef.current;
      if (
        inserted &&
        popup.query === "" &&
        text.slice(inserted.start, inserted.end) === inserted.inserted
      ) {
        // 打开后未输入内容直接再点「命令」: 撤销按钮自动插入的 "/" 并关闭
        setText(text.slice(0, inserted.start) + text.slice(inserted.end));
        dismissedRef.current = null;
        closePopup();
        requestAnimationFrame(() => {
          const node = textareaRef.current;
          if (!node) return;
          node.focus({ preventScroll: true });
          node.setSelectionRange(inserted.start, inserted.start);
        });
      } else {
        dismissPopup(true);
      }
      return;
    }

    setProjectOpen(false);
    setCtxOpen(false);
    const el = textareaRef.current;
    const pos = el?.selectionStart ?? text.length;
    const before = text.slice(0, pos);
    const prefix = before.length === 0 || /\s$/.test(before) ? "" : " ";
    const inserted = prefix + "/";
    setText(before + inserted + text.slice(pos));
    triggerPosRef.current = before.length + prefix.length;
    slashInsertRef.current = {
      start: before.length,
      end: before.length + inserted.length,
      inserted,
    };
    dismissedRef.current = null;
    setPopup({ kind: "command", query: "" });
    requestAnimationFrame(() => {
      const node = textareaRef.current;
      if (!node) return;
      node.focus({ preventScroll: true });
      const caret = before.length + inserted.length;
      node.setSelectionRange(caret, caret);
    });
  };

  const handleKey = (e: React.KeyboardEvent) => {
    // 弹层打开: 键盘全部路由给弹层 (Enter 确认 / ↑↓ 导航 / Esc 关闭), 不进入发送逻辑
    if (popup) {
      if (e.key === "ArrowDown" && !e.nativeEvent.isComposing) {
        e.preventDefault();
        (popup.kind === "mention" ? mentionRef : paletteRef).current?.move(1);
      } else if (e.key === "ArrowUp" && !e.nativeEvent.isComposing) {
        e.preventDefault();
        (popup.kind === "mention" ? mentionRef : paletteRef).current?.move(-1);
      } else if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
        e.preventDefault();
        if (popup.kind === "mention") mentionRef.current?.confirm();
        else paletteRef.current?.confirm();
      } else if (e.key === "Escape") {
        e.preventDefault();
        dismissPopup();
      }
      return;
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      // 显式只读召唤：即使主会话正在流式也可并行发起（只读 Worker 独立进程）
      if (summonTarget) {
        void handleSend("prompt");
        return;
      }
      // 对齐 pi TUI 官方行为: 运行中 Alt+Enter 排队 followUp, 空闲时 Alt+Enter 与 Enter 等价直接发送
      // (pi 的 followUp 队列只在下一次 turn 时投递, 空闲排队会造成消息悬挂不投递)
      if (isStreaming) {
        if (e.altKey && caps.followUp) handleSend("followUp");
        else if (!e.altKey && caps.steer) handleSend("steer");
        else showHint("当前 Agent 运行中不支持插话，请等待本轮结束或先中止");
      } else {
        handleSend("prompt");
      }
    }
  };

  const percent = contextUsage?.percent ?? null;
  const cuText = contextUsage
    ? `${Math.round((contextUsage.tokens ?? 0) / 1000)}k / ${Math.round(contextUsage.contextWindow / 1000)}k`
    : null;

  // 统计条的耗时要按秒走字, 但 store 只存事实数据不存渲染节拍, 所以计时器放组件里。
  // 只在运行中跑, 停下就清掉 (空闲时定格显示上一轮结果, 没有重渲染的必要);
  // 计数值本身没人读, 自增只为触发重渲染让下面的 Date.now() 重新求值
  //
  // 速度也走这个 tick 采样: 实时累加器在模块级 Map (不在 store), 每个 token 写它一次不会
  // 触发任何 React 渲染, 这里每秒拉一次即可 —— 渲染频率与改动前完全一致
  const [, setTick] = useState(0);
  useEffect(() => {
    if (!isStreaming) return;
    const t = setInterval(() => setTick((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [isStreaming]);

  // 运行中读墙上时钟, 结束后读 store 里定格的值
  const elapsedMs = turnStats
    ? turnStats.elapsedMs ?? (turnStats.startedAt ? Date.now() - turnStats.startedAt : 0)
    : 0;
  const statTokens = (n: number) => (n < 1000 ? String(n) : `${(n / 1000).toFixed(1)}k`);
  const statDuration = (ms: number) => {
    const total = Math.floor(ms / 1000);
    return total < 60 ? `${total}s` : `${Math.floor(total / 60)}m ${total % 60}s`;
  };
  // 输出速度: 模型真实生成速度 (output token ÷ 生成窗口), 已排除工具执行时间与 TTFT。
  // 旧口径用「本轮 output ÷ 整轮挂钟」, 会把工具执行时间摊进分母 —— 实测同一模型
  // 因工具占比不同显示值漂移 1.1x~2.9x, 不反映模型快慢。详见 lib/speed.ts 的口径说明。
  // 流式中每秒采样实时累加器; 结束后用 store 里定格的本轮加权平均
  const speedTokPerSec = isStreaming
    ? (activeSessionId ? sampleSpeed(activeSessionId) : null)
    : turnStats?.speed ?? null;
  // 缓存命中率的计算与双重判定整体抽入 lib/cacheHit.ts (检查器概览与这里共用一份),
  // 口径说明见该文件头部注释
  const cacheHitRate = cacheHit(turnStats, active?.tokenStats ?? null);

  return (
    // 悬浮输入卡容器: 居中定位与渐隐由 .composer-wrap 承担; .composer-dock 统一包裹上方悬浮卡片与输入卡
    <div className="composer-wrap" data-home={!activeSessionId || undefined}>
      <div ref={cardRef} className="composer-dock">
        {!activeSessionId && <EmptyState selected={emptyProject} onSelect={(path) => {
          onEmptyProjectChange?.(path);
          textareaRef.current?.focus();
        }} />}
        {activePlan && activePlan.items.length > 0 && activeSessionId && (
          <TodoPlanCard
            plan={activePlan}
            compactForce={!!activePrompt}
            onDismiss={() => dismissPlan(activeSessionId)}
          />
        )}
        {activePrompt && activeSessionId && (
          <GuidedPromptCard
            request={activePrompt}
            queueCount={promptQueueCount}
            escapeBlocked={!!popup || ctxOpen || projectOpen}
            onSubmit={(response) => void respondUserPrompt(activeSessionId, activePrompt.id, response)}
            onCancel={() => void respondUserPrompt(activeSessionId, activePrompt.id, { action: "cancel" })}
          />
        )}
        {isStreaming && steps > 0 && (
          <div role="status" className="flex items-center gap-2 px-3 text-label text-fg-3">
            <span className="live-dot" />
            <span className="truncate">{runningTool ? "正在执行 " + runningTool : "正在回复"}</span>
            <span className="shrink-0">· 本轮 {steps} 步</span>
          </div>
        )}
        <div className="composer" data-drop={dragOver || undefined}>
        {/* 拖入文件的放置提示: 盖满输入卡, 不拦截事件 (放置由 Tauri 原生事件接收, 与 DOM 无关) */}
        {dragOver && (
          <div className="composer-drop">
            <FilePlus2 className="h-5 w-5" />
            <span>松开以添加为引用</span>
          </div>
        )}
        {/* 排队条: 仅支持队列能力且队列非空时贴卡片上沿显示 */}
        {(caps.steer || caps.followUp) && (
          <QueueIndicator steering={active?.steeringQueue ?? []} followUp={active?.followUpQueue ?? []} />
        )}
        <div className="px-5 pt-3">
          {/* @引用 / /命令 浮层: 悬浮在输入卡上方 (与 RefsPopup 同模式), 不占卡片布局 */}
          <div ref={popupWrapRef} className="relative">
            {popup?.kind === "mention" && (
              <MentionPopup
                root={active?.cwd || emptyProject}
                query={popup.query}
                partners={summonPartners}
                onPick={handlePickMention}
                onPickPartner={handlePickPartner}
                onClose={() => dismissPopup(true)}
                ref={mentionRef}
              />
            )}
            {popup?.kind === "command" && (
              <CommandPalette
                sessionId={activeSessionId}
                remoteCommands={caps.remoteCommands}
                streaming={isStreaming}
                query={popup.query}
                onExecute={handleExecuteCommand}
                onClose={() => dismissPopup(true)}
                ref={paletteRef}
              />
            )}
          </div>
          {/* 显式只读召唤目标 chip + 引用 chips */}
          {(summonTarget || refs.length > 0) && (
            <div className="mb-2 flex flex-wrap gap-2">
              {summonTarget && (
                <span className="flex h-7 items-center gap-2 rounded-full border border-line-2 bg-accent-soft pl-2 pr-1 text-label text-fg">
                  <AgentBadge kind={summonTarget} size="sm" />
                  <Lock className="h-3 w-3 text-fg-3" />
                  <span>只读召唤 {AGENT_META[summonTarget]?.label ?? summonTarget}</span>
                  <button
                    type="button"
                    onClick={() => setSummonTarget(null)}
                    className="grid h-5 w-5 place-items-center rounded-full text-fg-4 transition duration-fast ease-out hover:bg-hover hover:text-fg"
                    title="取消召唤目标"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </span>
              )}
              {refs.map((r, i) => {
                const Icon = refIcon(r);
                const meta = refMetaText(r);
                return (
                  <span
                    key={i}
                    className="flex h-7 items-center gap-2 rounded-full bg-fg/[0.055] pl-3 pr-1 text-label text-fg-2"
                  >
                    <Icon className="h-3 w-3" />
                    <button
                      onClick={() => openPreview(r)}
                      className="max-w-[180px] truncate hover:underline"
                      title="点击预览"
                    >
                      {r.title}
                    </button>
                    {meta && <span className="text-label text-fg-4">{meta}</span>}
                    <button
                      onClick={() => setRefs((prev) => prev.filter((_, j) => j !== i))}
                      className="grid h-5 w-5 place-items-center rounded-full text-fg-4 transition duration-fast ease-out hover:bg-hover hover:text-fg"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                );
              })}
            </div>
          )}
          {/* 引用预览 popover */}
          {preview && (
            <div className="relative">
              <div className="popover absolute bottom-full left-0 z-50 mb-2 w-[420px] overflow-hidden view-in-soft">
                <div className="flex h-10 items-center justify-between border-b border-line pl-3 pr-2">
                  <span className="flex items-center gap-2 text-label font-medium text-fg">
                    {(() => {
                      const Icon = refIcon(preview.ref);
                      return <Icon className="h-4 w-4 text-fg-3" />;
                    })()}
                    {preview.ref.title}
                  </span>
                  <button
                    onClick={() => setPreview(null)}
                    className="grid h-7 w-7 place-items-center rounded-md text-fg-4 transition duration-fast ease-out hover:bg-hover hover:text-fg"
                  >
                    <X className="h-4 w-4" />
                  </button>
                </div>
                <div className="max-h-64 overflow-auto p-3">
                  {preview.loading ? (
                    <div className="flex items-center gap-2 text-label text-fg-4">
                      <Loader2 className="h-4 w-4 animate-spin" /> 加载预览…
                    </div>
                  ) : preview.ref.kind === "image" ||
                    preview.ref.kind === "screenshot" ||
                    preview.ref.kind === "clipboard-image" ? (
                    <img
                      src={`data:${preview.ref.mimeType};base64,${preview.ref.data}`}
                      alt={preview.ref.title}
                      className="max-h-56 rounded-md border border-line"
                    />
                  ) : (
                    <pre className="whitespace-pre-wrap font-mono text-label leading-relaxed text-fg-2">
                      {preview.content ?? ""}
                    </pre>
                  )}
                </div>
              </div>
            </div>
          )}
        </div>

        <textarea
          readOnly={creating}
          aria-label="输入消息"
          ref={textareaRef}
          value={text}
          onChange={handleChange}
          onKeyDown={handleKey}
          onKeyUp={handleKeyUp}
          onMouseUp={handleCursorMove}
          onPaste={handlePaste}
          placeholder={
            summonTarget
              ? `向 ${AGENT_META[summonTarget]?.label ?? summonTarget} 发起只读召唤`
              : isStreaming
                ? caps.steer
                  ? "运行中，可以补充指导"
                  : "Agent 正在运行"
                : "输入消息，@ 引用文件，/ 使用命令"
          }
          rows={1}
          className="max-h-[256px] w-full resize-none overflow-y-auto bg-transparent px-5 pb-1 pt-4 text-lead leading-relaxed text-fg outline-none placeholder:text-fg-4"
        />

        {/* 工具行: 左 = 项目 chip (仅空状态) / 引用 / 命令; 右 = 上下文用量 / 模型 / 思考 / 发送。
            状态区 shrink-0 不折行, 窄宽下由 @container 收窄次要标签 (见 index.css) */}
        {creating && !active && <p role="status" className="px-5 text-label text-fg-3">正在创建会话…</p>}
        {hint && <p className="px-5 text-right text-label text-warn">{hint}</p>}
        <div className="flex items-center justify-between gap-2 px-3 pb-2">
          {/* 左下: 项目 / 引用 / 命令入口 (不设 overflow-hidden, 否则向上弹出的选择列表与引用面板会被裁切) */}
          <div className="flex min-w-0 items-center gap-1">
            {!activeSessionId && (
              <div ref={projectWrapRef} className="relative min-w-0">
                {/* 空状态项目 chip: 取代原 ProjectCard 露头卡片, 选中值用于发送时自动建会话 */}
                <button
                  onClick={() => {
                    const next = !projectOpen;
                    if (next) {
                      setCtxOpen(false);
                      closePopup();
                    }
                    setProjectOpen(next);
                  }}
                  aria-expanded={projectOpen}
                  className="composer-opt-chip max-w-[min(180px,100%)]"
                  title="切换项目"
                >
                  <FolderGit2 className="h-[14px] w-[14px]" />
                  <span className="composer-project-label truncate">{emptyProjectDisplay}</span>
                  <ChevronDown className="cv h-3 w-3" />
                </button>
                {projectOpen && (
                  <div className="popover absolute bottom-full left-0 z-50 mb-2 max-h-[min(32vh,256px)] w-60 overflow-auto p-1 view-in-soft">
                    <button className="flex h-8 w-full items-center rounded-md px-3 text-body hover:bg-hover"
                      onClick={async () => {
                        setProjectOpen(false);
                        try {
                          const dir = await chooseDirectory({ directory: true, multiple: false, title: "选择项目目录" });
                          if (dir) onEmptyProjectChange?.(dir);
                        } catch {
                          showHint("无法打开目录选择器");
                        }
                        textareaRef.current?.focus();
                      }}>打开本地目录…</button>
                    {projects.filter((p) => !p.removed).map((p) => (
                        <button
                          key={p.path}
                          onClick={() => {
                            onEmptyProjectChange?.(p.path);
                            textareaRef.current?.focus();
                            setProjectOpen(false);
                          }}
                          className={`flex h-8 w-full items-center truncate rounded-md px-3 text-left text-body transition duration-fast ease-out hover:bg-hover ${
                            p.path === emptyProject ? "font-medium text-fg" : "text-fg-2"
                          }`}
                          title={p.path}
                        >
                          {p.display_name}
                        </button>
                    ))}
                  </div>
                )}
              </div>
            )}
            <div ref={refsWrapRef} className="relative shrink-0">
              <button
                onClick={() => {
                  const next = !ctxOpen;
                  if (next) {
                    setProjectOpen(false);
                    closePopup();
                  }
                  setCtxOpen(next);
                }}
                aria-expanded={ctxOpen}
                className="composer-opt-chip"
                title="引用文件或召唤伙伴（@）；图片和文件也可直接粘贴或拖入"
              >
                <Paperclip className="h-[14px] w-[14px]" />
                <span className="composer-opt-label">引用</span>
              </button>
              {ctxOpen && (
                <RefsPopup
                  root={active?.cwd || emptyProject}
                  onPick={(rs) => setRefs((prev) => [...prev, ...rs])}
                  onClose={() => setCtxOpen(false)}
                />
              )}
            </div>
            <button
              ref={commandBtnRef}
              onClick={toggleSlashCommand}
              aria-expanded={popup?.kind === "command"}
              className="composer-opt-chip"
              title="命令（/）"
            >
              <Slash className="h-[14px] w-[14px]" />
              <span className="composer-opt-label">命令</span>
            </button>
          </div>

          {/* 右下: 上下文用量 / 模型 / 思考 / 发送 */}
          <div className="flex shrink-0 items-center gap-1">
            {/* 上下文用量: 14px 圆环 + 百分比; 窄宽下 (@container) 只留圆环。
                圆环不做过渡: 每轮才变一次, 而且 stroke-dasharray 不在「只动 transform / opacity」之内 */}
            <div
              className="composer-context flex h-8 items-center gap-2 px-2 text-label tabular-nums text-fg-3"
              title={cuText ? `上下文 ${cuText} tokens` : "暂无上下文统计"}
            >
              <svg viewBox="0 0 16 16" className="h-[14px] w-[14px] shrink-0 -rotate-90" aria-hidden>
                <circle cx="8" cy="8" r="6" fill="none" stroke="var(--line-2)" strokeWidth="2.5" />
                {percent !== null && percent > 0 && (
                  <circle
                    cx="8"
                    cy="8"
                    r="6"
                    fill="none"
                    stroke={percent > 85 ? "var(--err)" : "var(--fg-2)"}
                    strokeWidth="2.5"
                    strokeDasharray={`${(Math.min(100, percent) / 100) * CTX_RING_C} ${CTX_RING_C}`}
                  />
                )}
              </svg>
              <span className="composer-ctx-label">
                {percent === null ? "--" : `${Math.round(percent)}%`}
              </span>
            </div>

            {/* 模型选择: 仅当当前 Agent 支持热切模型时展示 */}
            {active && caps.hotModelSwitch && (
              <ModelPicker
                provider={selProvider}
                model={currentModel}
                models={availableModels}
                onPick={(p, mId) => {
                  if (activeSessionId) setModel(activeSessionId, p, mId);
                }}
                disabled={!activeSessionId || availableModels.length === 0}
                openRef={modelSelectOpen}
              />
            )}
            {active && caps.thinkingLevel && (
              <MiniSelect
                label="思考强度"
                icon={Brain}
                value={thinkingLevel}
                options={availableThinkingLevels}
                onChange={(lv) => activeSessionId && setThinkingLevel(activeSessionId, lv)}
                disabled={!activeSessionId || availableThinkingLevels.length <= 1}
                openRef={thinkingSelectOpen}
              />
            )}
            {caps.permissionModes.length > 0 && permissionMode && (
              <MiniSelect
                label="权限模式 (一键切换)"
                icon={Shield}
                value={PERMISSION_MODE_LABELS[permissionMode] ?? permissionMode}
                options={caps.permissionModes.map((m) => PERMISSION_MODE_LABELS[m] ?? m)}
                onChange={(pickedLabel) => {
                  const raw = caps.permissionModes.find(
                    (m) => (PERMISSION_MODE_LABELS[m] ?? m) === pickedLabel
                  ) ?? pickedLabel;
                  if (activeSessionId) void setPermissionMode(activeSessionId, raw);
                }}
                disabled={!activeSessionId}
              />
            )}

            {/* 发送键三态: 没内容灰 (disabled) / 有内容强调色 (data-ready) / 运行中深色实心方块中止键 */}
            {isStreaming && !summonTarget ? (
              <button
                onClick={() => activeSessionId && abort(activeSessionId)}
                className="composer-send"
                data-stop="true"
                title="中止（运行中 Enter 发指导，Alt+Enter 排队）"
                aria-label="中止"
              >
                <Square className="h-3 w-3 fill-current" />
              </button>
            ) : (
              <button
                onClick={() => handleSend("prompt")}
                disabled={creating || (!text.trim() && refs.length === 0)}
                data-ready={Boolean(text.trim() || refs.length > 0)}
                className="composer-send"
                title={summonTarget ? `只读召唤 ${AGENT_META[summonTarget]?.label ?? summonTarget}（Enter）` : "发送（Enter）"}
                aria-label="发送"
              >
                <Send className="h-4 w-4" />
              </button>
            )}
          </div>
        </div>

        {/* 本轮运行统计: 顶替 pi-kitsune-ui 那条终端专用提示 (它带 ANSI + Nerd Font 码点, 已在
            store 的 notify 分支被过滤)。运行中实时跳动, settled 后定格, 下一轮 agent_start 重置 */}
        {turnStats && (
          // 与工具栏之间只隔 4px, 不画分隔线; 运行中提亮一档表示还在跳
          <div
            className={`mx-5 -mt-1 mb-2 flex h-5 items-center gap-4 text-meta tabular-nums transition-colors duration-fast ease-out ${
              isStreaming ? "text-fg-3" : "text-fg-4"
            }`}
          >
            <span className="flex items-center gap-1" title="本轮输入 token">
              <ArrowUp className="h-3 w-3" />
              {statTokens(turnStats.input + turnStats.liveInput)}
            </span>
            <span className="flex items-center gap-1" title="本轮输出 token">
              <ArrowDown className="h-3 w-3" />
              {statTokens(turnStats.output + turnStats.liveOutput)}
            </span>
            <span className="flex items-center gap-1" title="本轮成本">
              <DollarSign className="h-3 w-3" />
              {turnStats.cost.toFixed(4)}
            </span>
            <span className="flex items-center gap-1" title="本轮输出速度 (已排除工具执行时间与首字延迟)">
              <Gauge className="h-3 w-3" />
              {speedTokPerSec === null ? "—" : `${speedTokPerSec.toFixed(1)} tok/s`}
            </span>
            {cacheHitRate !== null && (
              <span
                className="flex items-center gap-1"
                title="缓存命中率 (最近一次调用) = cacheRead ÷ (input + cacheRead + cacheWrite), 缓存写入按未命中计"
              >
                <Database className="h-3 w-3" />
                CH{cacheHitRate.toFixed(1)}%
              </span>
            )}
            <span className="flex items-center gap-1" title="本轮耗时">
              <Clock className="h-3 w-3" />
              {statDuration(elapsedMs)}
            </span>
          </div>
        )}
        </div>
      </div>
    </div>
  );
}
