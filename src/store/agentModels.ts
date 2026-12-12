// 跨后端模型目录与缓存 store（供群聊建群弹窗、成员配置弹层等共用）
import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import type { AgentKind } from "../lib/agent";

export interface AgentModelOption {
  id: string;
  name: string;
  provider?: string | null;
  thinkingLevels: string[];
  defaultThinking?: string | null;
  isDefault: boolean;
}

export interface AgentModelCatalog {
  agentKind: AgentKind;
  models: AgentModelOption[];
  defaultProvider?: string | null;
  defaultModel?: string | null;
  defaultThinking?: string | null;
  permissionModes: string[];
  defaultPermissionMode?: string | null;
  source: string;
}

const DEFAULT_THINKING_FALLBACK: Record<AgentKind, string[]> = {
  pi: ["off", "minimal", "low", "medium", "high", "xhigh", "max"],
  claude: ["low", "medium", "high", "xhigh", "max"],
  codex: ["low", "medium", "high", "xhigh", "max"],
  agy: ["off", "low", "medium", "high", "xhigh"],
};

export const THINKING_LEVEL_LABELS: Record<string, string> = {
  off: "关闭 (off)",
  minimal: "极简 (minimal)",
  low: "低 (low)",
  medium: "中 (medium)",
  high: "高 (high)",
  xhigh: "极高 (xhigh)",
  max: "最大 (max)",
  ultra: "超限 (ultra)",
};

// 紧凑工具栏只显示中文，菜单配置和底层协议仍保留原始档位。
export const shortThinkingLabel = (level: string) => THINKING_LEVEL_LABELS[level]?.split(" (")[0] ?? level;

/** 推导某后端 + 选中模型下可用的思考深度档位列表 */
export function resolveThinkingLevels(
  agentKind: AgentKind,
  catalog: AgentModelCatalog | undefined,
  provider?: string | null,
  model?: string | null,
): string[] {
  if (catalog && model) {
    const exact = catalog.models.find(
      (m) => m.id === model && (!provider || !m.provider || m.provider === provider),
    );
    if (exact && exact.thinkingLevels.length > 0) {
      return exact.thinkingLevels;
    }
  }
  if (catalog && catalog.models.length > 0) {
    const def = catalog.models.find((m) => m.isDefault) ?? catalog.models[0];
    if (def && def.thinkingLevels.length > 0) {
      return def.thinkingLevels;
    }
  }
  return DEFAULT_THINKING_FALLBACK[agentKind];
}

/** 生成「跟随默认」的简洁副标题 */
export function describeCatalogDefault(catalog: AgentModelCatalog | undefined): string {
  if (!catalog) return "跟随 CLI 默认";
  if (catalog.defaultModel) {
    const matched = catalog.models.find(
      (m) =>
        m.id === catalog.defaultModel &&
        (!catalog.defaultProvider || !m.provider || m.provider === catalog.defaultProvider),
    );
    const label = matched?.name || catalog.defaultModel;
    if (catalog.agentKind === "pi" && catalog.defaultProvider) {
      return `${catalog.defaultProvider} / ${label}`;
    }
    return label;
  }
  const def = catalog.models.find((m) => m.isDefault);
  if (def) {
    if (catalog.agentKind === "pi" && def.provider) {
      return `${def.provider} / ${def.name}`;
    }
    return def.name;
  }
  return "跟随 CLI 默认";
}

interface AgentModelsStore {
  catalogByKind: Partial<Record<AgentKind, AgentModelCatalog>>;
  loadingByKind: Partial<Record<AgentKind, boolean>>;
  errorByKind: Partial<Record<AgentKind, string | null>>;
  loadCatalog: (kind: AgentKind, forceRefresh?: boolean) => Promise<AgentModelCatalog | null>;
}

const epochByKind: Record<AgentKind, number> = {
  pi: 0,
  claude: 0,
  agy: 0,
  codex: 0,
};

export const useAgentModelsStore = create<AgentModelsStore>((set, get) => ({
  catalogByKind: {},
  loadingByKind: {},
  errorByKind: {},

  loadCatalog: async (kind, forceRefresh = false) => {
    const existing = get().catalogByKind[kind];
    if (!forceRefresh && existing && !get().loadingByKind[kind]) {
      return existing;
    }
    const epoch = ++epochByKind[kind];
    set((s) => ({
      loadingByKind: { ...s.loadingByKind, [kind]: true },
      errorByKind: { ...s.errorByKind, [kind]: null },
    }));
    try {
      const data = await invoke<AgentModelCatalog>("list_agent_models", {
        agentKind: kind,
        forceRefresh,
      });
      if (epoch !== epochByKind[kind]) return null;
      set((s) => ({
        catalogByKind: { ...s.catalogByKind, [kind]: data },
        loadingByKind: { ...s.loadingByKind, [kind]: false },
        errorByKind: { ...s.errorByKind, [kind]: null },
      }));
      return data;
    } catch (e) {
      if (epoch !== epochByKind[kind]) return null;
      set((s) => ({
        loadingByKind: { ...s.loadingByKind, [kind]: false },
        errorByKind: { ...s.errorByKind, [kind]: String(e) },
      }));
      return null;
    }
  },
}));
