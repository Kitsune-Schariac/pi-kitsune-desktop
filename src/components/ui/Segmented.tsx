import { useLayoutEffect, useRef, type ReactNode } from "react";

// 分段控件: 浅填充轨道 + 一块选中底在选项之间滑动 (选中底 + 小阴影)。
// 全站「几个互斥视图 / 取值之间切换」只用它: 会话列表的最近/项目、检查器页签、统计时间范围、
// 外观模式、接口类型、思考档位……不再有下划线页签与各自手写的按钮组。
// 受控组件: value 为 null 表示当前没有选中项 (选中底隐藏)。

const SEG_SIZE = {
  sm: "h-6 px-2 text-label",
  md: "h-7 px-3 text-body",
} as const;

export type SegmentedSize = keyof typeof SEG_SIZE;

export interface SegmentedOption<T extends string> {
  value: T;
  label: ReactNode;
  title?: string;
  disabled?: boolean;
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
  size = "md",
  accent: _accent = false,
  disabled = false,
  fill = false,
  className = "",
  ariaLabel,
}: {
  value: T | null;
  options: readonly SegmentedOption<T>[];
  onChange: (value: T) => void;
  size?: SegmentedSize;
  /** 旧参数, 单色设计下选中项本来就是最高对比, 保留形参兼容调用方 */
  accent?: boolean;
  disabled?: boolean;
  /** 撑满容器宽, 各项等分 */
  fill?: boolean;
  className?: string;
  ariaLabel?: string;
}) {
  const rootRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLSpanElement>(null);
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const placedRef = useRef(false);
  const index = options.findIndex((o) => o.value === value);

  // 选中底定位 + FLIP: left / width 直接设到终点 (不做过渡), 再用 transform 从切换前「眼睛看到的位置」
  // 补间回 none。起点取当前帧的 getBoundingClientRect, 所以动画中途再切换也是从当前帧接着走。
  // 宽度变化 (ResizeObserver) 只重设不动画; 减弱动态效果下直接落位。
  useLayoutEffect(() => {
    const root = rootRef.current;
    const pill = pillRef.current;
    if (!root || !pill) return;

    const place = (animate: boolean) => {
      const btn = index >= 0 ? tabRefs.current[index] : null;
      if (!btn || btn.offsetWidth === 0) {
        pill.style.opacity = "0";
        placedRef.current = false;
        return;
      }
      const left = btn.offsetLeft;
      const width = btn.offsetWidth;
      // ResizeObserver 注册后会立刻回调一次: 位置没变就什么都不做, 否则会把刚起步的 FLIP 打断
      if (!animate && placedRef.current && pill.style.left === `${left}px` && pill.style.width === `${width}px`) return;
      let from: { left: number; width: number } | null = null;
      if (animate && placedRef.current && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
        // 祖先可能在做缩放 (收纳卡片展开中): 按根节点的实际缩放比把屏幕坐标换回布局坐标
        const r = root.getBoundingClientRect();
        const p = pill.getBoundingClientRect();
        const k = r.width / root.offsetWidth || 1;
        from = { left: (p.left - r.left) / k, width: p.width / k };
      }
      pill.style.opacity = "1";
      pill.style.left = `${left}px`;
      pill.style.width = `${width}px`;
      if (from && (Math.abs(from.left - left) > 0.5 || Math.abs(from.width - width) > 0.5)) {
        pill.style.transition = "none";
        pill.style.transform = `translateX(${from.left - left}px) scaleX(${from.width / width})`;
        void pill.offsetWidth;
        pill.style.transition = "";
        pill.style.transform = "";
      } else {
        pill.style.transition = "none";
        pill.style.transform = "";
        void pill.offsetWidth;
        pill.style.transition = "";
      }
      placedRef.current = true;
    };

    place(true);
    const ro = new ResizeObserver(() => place(false));
    ro.observe(root);
    tabRefs.current.forEach((t) => t && ro.observe(t));
    return () => ro.disconnect();
  }, [index, options.length]);

  return (
    <div
      ref={rootRef}
      role="tablist"
      aria-label={ariaLabel}
      // 轨道 10 圆角 − 3 内边距 = 滑块 7 圆角 (同心); 轨道不描边, 只用浅填充
      className={`${fill ? "flex w-full" : "inline-flex"} relative shrink-0 gap-[2px] rounded-md bg-fg/[0.055] p-[3px] ${className}`}
    >
      <span ref={pillRef} className="seg-pill" aria-hidden />
      {options.map((opt, i) => {
        const on = opt.value === value;
        return (
          <button
            key={opt.value}
            ref={(el) => {
              tabRefs.current[i] = el;
            }}
            type="button"
            role="tab"
            title={opt.title}
            aria-selected={on}
            disabled={disabled || opt.disabled}
            onClick={() => {
              if (!on) onChange(opt.value);
            }}
            className={`relative inline-flex items-center justify-center gap-1 whitespace-nowrap rounded-[7px] transition-colors duration-fast ease-out disabled:cursor-not-allowed disabled:opacity-40 ${
              fill ? "min-w-0 flex-1" : ""
            } ${SEG_SIZE[size]} ${on ? "font-medium text-fg" : "text-fg-3 hover:text-fg"}`}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}
