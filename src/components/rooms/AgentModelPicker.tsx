// 群聊/跨 Agent 通用模型选择器:
// - 菜单 portal 到 document.body (z-[120])，绝不被弹窗或头部 overflow 裁切；
// - 多供应商后端（如 Pi）自动展示 provider 筛选胶囊 + 搜索过滤；
// - 始终提供「跟随默认」与「手动输入自定义模型 ID」兜底，支持一键刷新/探测实时目录。
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, Cpu, Loader2, RefreshCw, Search, Sparkles } from "lucide-react";
import { AGENT_META, type AgentKind } from "../../lib/agent";
import {
  describeCatalogDefault,
  useAgentModelsStore,
  type AgentModelOption,
} from "../../store/agentModels";

const MENU_MAX_H = 340;
const MENU_MIN_W = 300;

export function AgentModelPicker({
  agentKind,
  provider,
  model,
  onChange,
  disabled = false,
  className = "",
}: {
  agentKind: AgentKind;
  provider?: string | null;
  model?: string | null;
  onChange: (next: { provider: string | null; model: string | null }) => void;
  disabled?: boolean;
  className?: string;
}) {
  const catalog = useAgentModelsStore((s) => s.catalogByKind[agentKind]);
  const loading = useAgentModelsStore((s) => s.loadingByKind[agentKind] ?? false);
  const error = useAgentModelsStore((s) => s.errorByKind[agentKind] ?? null);
  const loadCatalog = useAgentModelsStore((s) => s.loadCatalog);

  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [selectedProvider, setSelectedProvider] = useState<string>("__all__");
  const [activeIdx, setActiveIdx] = useState(0);
  const [pos, setPos] = useState<CSSProperties | null>(null);

  const btnRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  // 首次挂载或切换 agentKind 时自动加载模型目录（本地配置/缓存毫秒级返回）
  useEffect(() => {
    void loadCatalog(agentKind, false);
  }, [agentKind, loadCatalog]);

  // 打开菜单时重置筛选并定位当前 provider
  useEffect(() => {
    if (!open) return;
    setQuery("");
    setSelectedProvider(agentKind === "pi" && provider ? provider : "__all__");
    setActiveIdx(0);
    requestAnimationFrame(() => searchRef.current?.focus({ preventScroll: true }));
  }, [open, agentKind, provider]);

  // 定位计算（挂 body fixed，下方放不下自动向上翻）
  useLayoutEffect(() => {
    if (!open || !btnRef.current) return;
    const r = btnRef.current.getBoundingClientRect();
    const menuW = Math.min(Math.max(r.width, MENU_MIN_W), window.innerWidth - 16);
    const below = window.innerHeight - r.bottom - 8;
    const up = below < Math.min(MENU_MAX_H, 260) && r.top > below;
    const left = Math.max(8, Math.min(r.left, window.innerWidth - menuW - 8));
    setPos({
      position: "fixed",
      left,
      width: menuW,
      maxHeight: Math.min(MENU_MAX_H, (up ? r.top : below) - 8),
      ...(up ? { bottom: window.innerHeight - r.top + 4 } : { top: r.bottom + 4 }),
    });
  }, [open, catalog?.models.length]);

  // 外部点击 / 触发钮祖先滚动 / 窗口缩放 / Esc 收起
  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (menuRef.current?.contains(t) || btnRef.current?.contains(t)) return;
      setOpen(false);
    };
    // 严格遵守 spec：仅当触发钮祖先滚动时收起，避免菜单自身或后台时间线滚动误关
    const onScroll = (e: Event) => {
      if (!(e.target as Node).contains(btnRef.current)) return;
      setOpen(false);
    };
    const onResize = () => setOpen(false);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
        btnRef.current?.focus({ preventScroll: true });
      }
    };
    window.addEventListener("mousedown", onDown, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("mousedown", onDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  const models = catalog?.models ?? [];

  // 多供应商列表（如 Pi 的 10+ provider；单供应商如 openai/anthropic/agy 不显示胶囊栏）
  const providers = useMemo(() => {
    const list: string[] = [];
    for (const m of models) {
      if (m.provider && !list.includes(m.provider)) {
        list.push(m.provider);
      }
    }
    return list;
  }, [models]);
  const hasMultiProviders = providers.length > 1;

  const filteredModels = useMemo(() => {
    const q = query.trim().toLowerCase();
    return models.filter((m) => {
      if (hasMultiProviders && selectedProvider !== "__all__" && m.provider !== selectedProvider) {
        return false;
      }
      if (!q) return true;
      return (
        m.id.toLowerCase().includes(q) ||
        m.name.toLowerCase().includes(q) ||
        (m.provider ?? "").toLowerCase().includes(q)
      );
    });
  }, [models, hasMultiProviders, selectedProvider, query]);

  const trimmedQuery = query.trim();
  const hasExactMatch = useMemo(
    () =>
      trimmedQuery !== "" &&
      filteredModels.some(
        (m) =>
          m.id.toLowerCase() === trimmedQuery.toLowerCase() ||
          m.name.toLowerCase() === trimmedQuery.toLowerCase(),
      ),
    [filteredModels, trimmedQuery],
  );

  type MenuChoice =
    | { kind: "default" }
    | { kind: "option"; opt: AgentModelOption }
    | { kind: "custom"; id: string; provider: string | null };

  const choices = useMemo<MenuChoice[]>(() => {
    const list: MenuChoice[] = [];
    if (!trimmedQuery) {
      list.push({ kind: "default" });
    }
    for (const opt of filteredModels) {
      list.push({ kind: "option", opt });
    }
    if (trimmedQuery && !hasExactMatch) {
      const customProv =
        hasMultiProviders && selectedProvider !== "__all__"
          ? selectedProvider
          : agentKind === "pi"
            ? provider ?? catalog?.defaultProvider ?? null
            : null;
      list.push({ kind: "custom", id: trimmedQuery, provider: customProv });
    }
    return list;
  }, [
    trimmedQuery,
    filteredModels,
    hasExactMatch,
    hasMultiProviders,
    selectedProvider,
    agentKind,
    provider,
    catalog?.defaultProvider,
  ]);

  useEffect(() => {
    setActiveIdx(0);
  }, [query, selectedProvider]);

  useEffect(() => {
    if (!open) return;
    menuRef.current
      ?.querySelector<HTMLElement>(`[data-mp-idx="${activeIdx}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [open, activeIdx]);

  const commitChoice = (c: MenuChoice) => {
    if (c.kind === "default") {
      onChange({ provider: null, model: null });
    } else if (c.kind === "option") {
      onChange({
        provider: agentKind === "pi" ? c.opt.provider ?? null : null,
        model: c.opt.id,
      });
    } else {
      onChange({
        provider: c.provider,
        model: c.id,
      });
    }
    setOpen(false);
    btnRef.current?.focus({ preventScroll: true });
  };

  const handleSearchKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (choices.length === 0) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIdx((i) => (i + 1) % choices.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIdx((i) => (i - 1 + choices.length) % choices.length);
    } else if (e.key === "Enter" && !e.nativeEvent.isComposing) {
      e.preventDefault();
      const target = choices[Math.min(activeIdx, choices.length - 1)];
      if (target) commitChoice(target);
    }
  };

  // 触发钮显示文本
  const currentOption = useMemo(() => {
    if (!model) return null;
    return (
      models.find(
        (m) => m.id === model && (!provider || !m.provider || m.provider === provider),
      ) ?? null
    );
  }, [models, model, provider]);

  const defaultSummary = describeCatalogDefault(catalog);
  const triggerTitle = model
    ? provider && agentKind === "pi"
      ? `${provider} / ${model}`
      : model
    : `跟随默认（${defaultSummary}）`;

  return (
    <>
      <button
        ref={btnRef}
        type="button"
        disabled={disabled}
        title={triggerTitle}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => !disabled && setOpen((v) => !v)}
        className={`inline-flex h-7 min-w-0 items-center gap-2 rounded-md border bg-card px-2 text-left text-label shadow-sm outline-none transition duration-fast ease-out disabled:cursor-not-allowed disabled:opacity-40 ${
          open
            ? "border-line-2 shadow-[var(--shadow-sm),0_0_0_3px_var(--accent-soft)]"
            : "border-edge hover:border-line"
        } ${className}`}
      >
        <Cpu className="h-3 w-3 shrink-0 text-fg-4" />
        {model ? (
          <span className="flex min-w-0 flex-1 items-center gap-1 overflow-hidden">
            {agentKind === "pi" && provider && (
              <span className="shrink-0 rounded bg-well px-1 font-mono text-meta text-fg-3">
                {provider}
              </span>
            )}
            <span className="min-w-0 truncate text-fg">
              {currentOption?.name || model}
            </span>
          </span>
        ) : (
          <span className="min-w-0 flex-1 truncate text-fg-3">
            跟随默认
            {defaultSummary !== "跟随 CLI 默认" && (
              <span className="ml-1 text-meta text-fg-4">· {defaultSummary}</span>
            )}
          </span>
        )}
        <ChevronDown
          className={`h-[14px] w-[14px] shrink-0 text-fg-4 transition-transform duration-fast ${open ? "rotate-180" : ""}`}
        />
      </button>

      {open &&
        pos &&
        createPortal(
          <div
            ref={menuRef}
            data-model-picker-menu
            role="listbox"
            style={pos}
            className="popover z-[120] flex flex-col overflow-hidden view-in-soft"
            onMouseDown={(e) => {
              // 点在搜索框外时不抢焦点也不让外层遮罩误收起
              if (e.target !== searchRef.current) e.stopPropagation();
            }}
          >
            {/* 顶部搜索框 + 实时刷新按钮 */}
            <div className="flex shrink-0 items-center gap-2 border-b border-line px-2 py-2">
              <Search className="h-[14px] w-[14px] shrink-0 text-fg-4" />
              <input
                ref={searchRef}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={handleSearchKeyDown}
                placeholder={`搜索 ${AGENT_META[agentKind].label} 模型或输入自定义 ID…`}
                className="min-w-0 flex-1 bg-transparent text-label text-fg outline-none placeholder:text-fg-4"
              />
              <button
                type="button"
                disabled={loading}
                onClick={() => void loadCatalog(agentKind, true)}
                className="grid h-6 w-6 shrink-0 place-items-center rounded text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg disabled:opacity-40"
                title="从本机 CLI 实时刷新模型目录"
                aria-label="刷新模型目录"
              >
                <RefreshCw className={`h-3 w-3 ${loading ? "animate-spin" : ""}`} />
              </button>
            </div>

            {/* 多供应商胶囊栏（如 Pi 的 models.json） */}
            {hasMultiProviders && (
              <div className="flex max-h-24 shrink-0 flex-wrap gap-1 overflow-y-auto border-b border-line bg-well/40 px-2 py-2">
                <button
                  type="button"
                  onClick={() => setSelectedProvider("__all__")}
                  className={`h-6 rounded-full px-2 text-meta transition-colors duration-fast ease-out ${
                    selectedProvider === "__all__"
                      ? "bg-accent font-medium text-on-accent"
                      : "bg-card text-fg-3 hover:text-fg"
                  }`}
                >
                  全部 ({models.length})
                </button>
                {providers.map((p) => (
                  <button
                    key={p}
                    type="button"
                    onClick={() => setSelectedProvider(p)}
                    className={`h-6 rounded-full px-2 text-meta transition-colors duration-fast ease-out ${
                      selectedProvider === p
                        ? "bg-accent font-medium text-on-accent"
                        : "bg-card text-fg-3 hover:text-fg"
                    }`}
                  >
                    {p}
                  </button>
                ))}
              </div>
            )}

            {/* 选项列表 */}
            <div className="min-h-0 flex-1 overflow-y-auto p-1">
              {loading && models.length === 0 && (
                <div className="flex items-center justify-center gap-2 py-6 text-label text-fg-3">
                  <Loader2 className="h-4 w-4 animate-spin text-accent" />
                  <span>正在读取模型目录…</span>
                </div>
              )}

              {error && (
                <div className="mx-1 mb-1 rounded bg-[color-mix(in_srgb,var(--err)_10%,transparent)] px-2 py-1 text-meta text-err">
                  刷新失败：{error}
                </div>
              )}

              {choices.map((c, idx) => {
                const isActive = idx === activeIdx;
                if (c.kind === "default") {
                  const selected = !model;
                  return (
                    <button
                      key="__default__"
                      type="button"
                      data-mp-idx={idx}
                      onMouseEnter={() => setActiveIdx(idx)}
                      onClick={() => commitChoice(c)}
                      className={`flex w-full items-center gap-2 rounded-md px-2 py-2 text-left transition-colors duration-fast ease-out ${
                        isActive ? "bg-hover" : ""
                      } ${selected ? "font-medium text-fg" : "text-fg-2"}`}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="truncate text-label">跟随 CLI 默认</div>
                        <div className="truncate text-meta text-fg-4">{defaultSummary}</div>
                      </div>
                      {selected && <Check className="h-[14px] w-[14px] shrink-0 text-accent" />}
                    </button>
                  );
                }

                if (c.kind === "custom") {
                  return (
                    <button
                      key={`__custom__:${c.id}`}
                      type="button"
                      data-mp-idx={idx}
                      onMouseEnter={() => setActiveIdx(idx)}
                      onClick={() => commitChoice(c)}
                      className={`flex w-full items-center gap-2 rounded-md border-t border-line px-2 py-2 text-left transition-colors duration-fast ease-out ${
                        isActive ? "bg-hover text-fg" : "text-fg-2"
                      }`}
                    >
                      <Sparkles className="h-3 w-3 shrink-0 text-accent" />
                      <span className="min-w-0 flex-1 truncate text-label">
                        使用自定义模型{" "}
                        <span className="font-mono font-medium text-fg">
                          {c.provider && agentKind === "pi" ? `${c.provider} / ${c.id}` : c.id}
                        </span>
                      </span>
                    </button>
                  );
                }

                const opt = c.opt;
                const selected =
                  model === opt.id &&
                  (agentKind !== "pi" || !provider || !opt.provider || provider === opt.provider);
                return (
                  <button
                    key={`${opt.provider ?? ""}\0${opt.id}`}
                    type="button"
                    data-mp-idx={idx}
                    onMouseEnter={() => setActiveIdx(idx)}
                    onClick={() => commitChoice(c)}
                    className={`flex w-full items-center gap-2 rounded-md px-2 py-2 text-left transition-colors duration-fast ease-out ${
                      isActive ? "bg-hover" : ""
                    } ${selected ? "font-medium text-fg" : "text-fg-2"}`}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-1">
                        <span className="truncate text-label">{opt.name}</span>
                        {opt.isDefault && (
                          <span className="shrink-0 rounded bg-well px-1 text-meta text-fg-4">
                            默认
                          </span>
                        )}
                      </div>
                      {(opt.name !== opt.id || (hasMultiProviders && selectedProvider === "__all__" && opt.provider)) && (
                        <div className="flex items-center gap-1 truncate font-mono text-meta text-fg-4">
                          {hasMultiProviders && selectedProvider === "__all__" && opt.provider && (
                            <span className="shrink-0 text-fg-3">{opt.provider}</span>
                          )}
                          {hasMultiProviders && selectedProvider === "__all__" && opt.provider && (
                            <span>·</span>
                          )}
                          <span className="truncate">{opt.id}</span>
                        </div>
                      )}
                    </div>
                    {selected && <Check className="h-[14px] w-[14px] shrink-0 text-accent" />}
                  </button>
                );
              })}

              {/* 无缓存模型时（例如 Antigravity 尚未跑过单聊）提供一键实机探测按钮 */}
              {!loading && models.length === 0 && (
                <div className="space-y-2 border-t border-line px-2 py-3 text-center">
                  <div className="text-meta text-fg-4">
                    尚未缓存 {AGENT_META[agentKind].label} 模型目录，可手动输入或立即探测
                  </div>
                  <button
                    type="button"
                    onClick={() => void loadCatalog(agentKind, true)}
                    className="inline-flex h-7 items-center gap-1 rounded-md border border-edge bg-card px-3 text-meta font-medium text-fg transition-colors duration-fast ease-out hover:border-line-2 hover:bg-hover"
                  >
                    <RefreshCw className="h-3 w-3" />
                    立即探测可用模型
                  </button>
                </div>
              )}
            </div>
          </div>,
          document.body,
        )}
    </>
  );
}
