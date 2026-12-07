import { getCurrentWindow } from "@tauri-apps/api/window";
import { Minus, Square, X } from "lucide-react";

// 窗口三键 (无边框窗口): 独立一层压在所有覆盖层之上 (z-60), 设置窗、抽屉打开时照样能最小化 / 关窗。
// - 位置: #app-root 右上角, 高 48 与各列顶行同高; 各顶行右侧留 140px 给它
// - capability 已放行 core:window:allow-{minimize,toggle-maximize,close,start-dragging}
// - 关闭走系统窗口销毁路径 → lib.rs on_window_event(Destroyed) → stop_all, 与原生一致
export function WindowControls() {
  return (
    <div className="absolute right-0 top-0 z-[60] flex h-12">
      <button
        onClick={() => getCurrentWindow().minimize()}
        className="grid h-12 w-11 place-items-center text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
        aria-label="最小化"
        title="最小化"
      >
        <Minus className="h-[15px] w-[15px]" />
      </button>
      <button
        onClick={() => getCurrentWindow().toggleMaximize()}
        className="grid h-12 w-11 place-items-center text-fg-3 transition-colors duration-fast ease-out hover:bg-hover hover:text-fg"
        aria-label="最大化 / 还原"
        title="最大化 / 还原"
      >
        <Square className="h-[13px] w-[13px]" />
      </button>
      <button
        onClick={() => getCurrentWindow().close()}
        className="grid h-12 w-11 place-items-center text-fg-3 transition-colors duration-fast ease-out hover:bg-[#c42b1c] hover:text-white"
        aria-label="关闭窗口"
        title="关闭"
      >
        <X className="h-[15px] w-[15px]" />
      </button>
    </div>
  );
}
