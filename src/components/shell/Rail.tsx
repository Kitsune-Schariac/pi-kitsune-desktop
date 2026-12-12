import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  MessagesSquare, Sparkles, Package, ChartNoAxesColumn, Settings2,
} from "lucide-react";
import { useUiStore } from "../../store/ui";
import type { SettingsSection } from "../settings/SettingsWindow";

// logo 用 new URL 走 Vite 资产解析: 本项目没有 vite/client 类型声明文件,
// import "*.svg" 的写法会被 tsc (noUnusedLocals / 缺模块声明) 拒绝
const logoUrl = new URL("../../assets/logo.svg", import.meta.url).href;

/**
 * 图标轨 (框架 C 第一列): 会话开关会话列表, Skill / Package 开抽屉,
 * 统计 / 设置直接打开设置窗的对应分区。
 * 激活态 = 选中底 + 小阴影 (见 index.css .rail-btn)。
 * 顶部 48px logo 区与各列顶行同高, 同时是窗口拖动区; 版本号放在 logo 的悬停提示里
 * (自绘壳没有系统边框, 应用版本无处可见; 从 Rust 端 app_version 取, 与 tauri.conf.json 同步)。
 */
export function Rail({
  yieldPane,
  onOpenPanel,
  onOpenSettings,
}: {
  yieldPane: boolean;
  onOpenPanel: (kind: "skills" | "packages") => void;
  onOpenSettings: (section: SettingsSection) => void;
}) {
  const paneOpen = useUiStore((s) => s.paneOpen);
  const togglePane = useUiStore((s) => s.togglePane);
  const [version, setVersion] = useState<string | null>(null);

  useEffect(() => {
    invoke<string>("app_version")
      .then(setVersion)
      .catch(() => setVersion(null));
  }, []);

  const brand = version ? `Pi Kitsune v${version}` : "Pi Kitsune";

  return (
    <nav
      className="shell-rail flex w-[52px] shrink-0 flex-col items-center gap-1 pb-2"
      aria-label="主导航"
    >
      {/* logo 不是按钮: 整块可拖动窗口、双击最大化 */}
      <div
        data-tauri-drag-region="deep"
        className="grid h-12 w-full shrink-0 select-none place-items-center"
        title={brand}
        aria-label={brand}
        role="img"
      >
        <img src={logoUrl} alt="" className="h-8 w-8" aria-hidden />
      </div>
      <button
        className={`rail-btn ${paneOpen && !yieldPane ? "on" : ""}`}
        onClick={() => {
          if (yieldPane) useUiStore.getState().setInspectorOpen(false);
          if (!yieldPane || !paneOpen) togglePane();
        }}
        title={paneOpen && !yieldPane ? "收起会话列表" : "展开会话列表"}
        aria-label="会话"
        aria-pressed={paneOpen && !yieldPane}
      >
        <MessagesSquare className="h-[18px] w-[18px]" />
      </button>
      <button className="rail-btn" onClick={() => onOpenPanel("skills")} title="Skill" aria-label="Skill">
        <Sparkles className="h-[18px] w-[18px]" />
      </button>
      <button
        className="rail-btn"
        onClick={() => onOpenPanel("packages")}
        title="pi Package"
        aria-label="pi Package"
      >
        <Package className="h-[18px] w-[18px]" />
      </button>
      <button
        className="rail-btn"
        onClick={() => onOpenSettings("stats")}
        title="统计"
        aria-label="统计"
      >
        <ChartNoAxesColumn className="h-[18px] w-[18px]" />
      </button>
      <span className="flex-1" />
      <button className="rail-btn" onClick={() => onOpenSettings("theme")} title="设置" aria-label="设置">
        <Settings2 className="h-[18px] w-[18px]" />
      </button>
    </nav>
  );
}
