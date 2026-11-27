// @ 引用候选浮层: 项目文件 (list_files_recursive) + 技能 (list_skills_and_packages) 两源混合
// 键盘路由由 InputBar 统一处理 (↑↓/Enter/Esc), 本组件经 ref 暴露 move/confirm 供其调用
// 选中回调 PathRef, 与「上下文」按钮同构 (chips 渲染/预览/移除全复用)

import { useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FileText, Sparkles, Loader2, AlertCircle, X, Lock } from "lucide-react";
import type { PathRef } from "../../lib/refs";
import type { AgentDescriptor, AgentKind } from "../../lib/agent";
import { AgentBadge } from "../AgentBadge";

interface FileEntry {
  name: string;
  path: string;
  size: number | null;
  mtime: number | null;
}

interface SkillInfo {
  name: string;
  description: string;
  path: string;
}

/** 扁平候选: partner(可选) → file → skill, 组内按匹配分排序 */
export interface MentionCandidate {
  kind: "partner" | "file" | "skill";
  title: string;
  path: string;
  /** 副标题: 伙伴=只读召唤提示, 文件=所在目录, 技能=描述 */
  sub: string;
  meta?: { size?: number };
  agentKind?: AgentKind;
}

export interface MentionPopupHandle {
  move: (delta: number) => void;
  confirm: () => void;
}

/**
 * 匹配分: basename 前缀 4 > basename 子串 3 > 路径段对齐命中 2 > 路径子串 1, 不匹配 -1
 * 排序: 分高在前, 同分名称短者优先 (文件名越短越像用户要找的)
 *
 * 归一化关键: Windows 路径是反斜杠 (C:\...\yfz\index.vue), 用户输入正斜杠 (yfz/index),
 * 分隔符不统一会导致多级路径片段永远匹配不上 —— 两侧统一成小写 + 正斜杠再比对
 */
function score(title: string, path: string, query: string): number {
  const norm = (s: string) => s.toLowerCase().replace(/\\/g, "/");
  const q = norm(query);
  const base = norm(title);
  const full = norm(path);
  if (base.startsWith(q)) return 4;
  if (base.includes(q)) return 3;
  // 路径段对齐: query 含多级路径段 (yfz/index) 且整段命中归一化路径 → 优于单段路径子串
  if (q.includes("/") && full.includes(q)) return 2;
  if (full.includes(q)) return 1;
  return -1;
}

export function filterMentionCandidates(
  files: FileEntry[],
  skills: SkillInfo[],
  root: string,
  query: string,
  partners: AgentDescriptor[] = [],
): MentionCandidate[] {
  const q = query.trim().toLowerCase();
  const out: MentionCandidate[] = [];
  // 伙伴分组：仅在有可用外部伙伴时展示，支持按 kind / badge / label 过滤
  for (const p of partners) {
    if (!p.available) continue;
    if (
      !q ||
      p.kind.toLowerCase().includes(q) ||
      p.label.toLowerCase().includes(q) ||
      p.badge.toLowerCase().includes(q) ||
      "伙伴".includes(q) ||
      "agent".includes(q)
    ) {
      out.push({
        kind: "partner",
        title: p.label,
        path: `partner:${p.kind}`,
        sub: `只读召唤 ${p.label}（第二意见，不修改文件）`,
        agentKind: p.kind,
      });
    }
  }
  if (q) {
    const fileHits: { c: MentionCandidate; s: number }[] = [];
    for (const f of files) {
      const s = score(f.name, f.path, q);
      if (s >= 0) fileHits.push({ c: { kind: "file", title: f.name, path: f.path, sub: relDir(f.path, root), meta: { size: f.size ?? undefined } }, s });
    }
    // 空查询展示上限 50: 大项目全量渲染会卡; 有查询时按匹配度截断同样上限
    fileHits.sort((a, b) => b.s - a.s || a.c.title.length - b.c.title.length);
    out.push(...fileHits.slice(0, 50).map((h) => h.c));
    const skillHits: { c: MentionCandidate; s: number }[] = [];
    for (const sk of skills) {
      const s = score(sk.name, sk.path, q);
      if (s >= 0) skillHits.push({ c: { kind: "skill", title: sk.name, path: sk.path, sub: sk.description || "skill" }, s });
    }
    skillHits.sort((a, b) => b.s - a.s || a.c.title.length - b.c.title.length);
    out.push(...skillHits.slice(0, 50).map((h) => h.c));
  } else {
    // 空查询: 文件按名称排序取前 50 (扫描输出已按目录序, 这里按名称稳定排序), 技能全量
    const fileSorted = [...files].sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
    out.push(...fileSorted.slice(0, 50).map((f) => ({ kind: "file" as const, title: f.name, path: f.path, sub: relDir(f.path, root), meta: { size: f.size ?? undefined } })));
    out.push(...skills.slice(0, 50).map((s) => ({ kind: "skill" as const, title: s.name, path: s.path, sub: s.description || "skill" })));
  }
  return out;
}

/** 文件所在目录 (相对 root), 用于候选行副标题; root 前缀不匹配时退化为完整目录 */
function relDir(path: string, root: string): string {
  const dirs = path.split(/[\\/]/);
  dirs.pop();
  const dir = dirs.join("/");
  // root 与扫描 path 的分隔符可能不一致 (\ vs /), 统一成 / 再比前缀;
  // 前缀带尾斜杠边界: 防 root=C:/proj 误匹配 c:/proj2/... (根直属文件退化显示完整路径, 可接受)
  const rootNorm = root.replace(/[\\/]+$/, "").toLowerCase().replace(/\\/g, "/");
  const dirLower = dir.toLowerCase();
  if (dirLower === rootNorm) return ".";
  if (dirLower.startsWith(rootNorm + "/")) {
    return dir.slice(root.length).replace(/^[\\/]+/, "") || ".";
  }
  return dir || ".";
}

/** 文件列表按 root 缓存: cwd 切换失效重扫, 同项目重复打开 @ 不重复扫描大项目 */
let fileCache: { root: string; files: FileEntry[] } | null = null;

export function MentionPopup({ root, query, partners = [], onPick, onPickPartner, onClose, ref }: {
  root: string;
  query: string;
  partners?: AgentDescriptor[];
  onPick: (r: PathRef) => void;
  onPickPartner?: (kind: AgentKind) => void;
  onClose: () => void;
  ref?: React.Ref<MentionPopupHandle>;
}) {
  const [files, setFiles] = useState<FileEntry[] | null>(null);
  const [skills, setSkills] = useState<SkillInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [active, setActive] = useState(0);
  // 仅键盘导航递增, 用于触发滚动跟随 (鼠标悬停不自动滚动)
  const [navSeq, setNavSeq] = useState(0);
  const listRef = useRef<HTMLDivElement>(null);
  const rowRefs = useRef<(HTMLDivElement | null)[]>([]);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  // 记录上次鼠标坐标: 键盘滚动列表时静止指针不会误触发悬停抢走高亮
  const lastMouseRef = useRef<{ x: number; y: number } | null>(null);
  // Everything 搜索层: searchResults 有值则作为文件源; searchDegraded 为 true 后不再重试
  // (es 缺失/超时会重复触发 500ms 超时, 降级一次后直接用全量扫描, 避免每次击键都卡)
  const [searchResults, setSearchResults] = useState<FileEntry[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [searchDegraded, setSearchDegraded] = useState(false);
  // 搜索请求竞态保护: 快速连续输入只采纳最后一次响应 (hook-guidelines reqId 模式)
  const searchReqId = useRef(0);

  // 文件源: 无项目 (root 空) 直接空数组 → 前端显示空态; 有缓存且 root 未变则复用
  useEffect(() => {
    if (!root) { setFiles([]); return; }
    if (fileCache && fileCache.root === root) { setFiles(fileCache.files); return; }
    setFiles(null);
    let cancelled = false;
    invoke<FileEntry[]>("list_files_recursive", { root })
      .then((list) => {
        if (cancelled) return;
        fileCache = { root, files: list };
        setFiles(list);
      })
      .catch((e) => { if (!cancelled) setError(String(e)); });
    return () => { cancelled = true; };
  }, [root]);

  // 技能源: 每次打开拉取 (列表小, 且技能可能新装, 不做缓存)
  useEffect(() => {
    let cancelled = false;
    invoke<{ skills: SkillInfo[] }>("list_skills_and_packages")
      .then((v) => { if (!cancelled) setSkills(v.skills || []); })
      .catch((e) => { if (!cancelled) setError(String(e)); });
    return () => { cancelled = true; };
  }, []);

  // Everything 搜索源: query 非空时走 search_files (毫秒级), 结果替代全量扫描;
  // 失败静默降级 (不弹错误条) —— 增强层不允许打断 @ 引用主流程
  useEffect(() => {
    const q = query.trim();
    // query/root 变化先清掉上次结果, 防止新 query 搜索返回前误显示旧匹配;
    // 空 query 时递增 reqId 作废在途请求, 避免旧回调污染 state
    searchReqId.current++;
    setSearchResults(null);
    setSearching(false);
    if (!q || searchDegraded) return;
    const id = ++searchReqId.current;
    setSearching(true);
    invoke<FileEntry[]>("search_files", { query: q, root })
      .then((list) => {
        if (searchReqId.current !== id) return;
        setSearchResults(list);
        setSearching(false);
      })
      .catch(() => {
        if (searchReqId.current !== id) return;
        // es 不可用/超时: 记下降级, 后续 query 变更直接走全量 files, 不再重试 es
        setSearchDegraded(true);
        setSearchResults(null);
        setSearching(false);
      });
  }, [query, root, searchDegraded]);

  // 加载态判定: 全量未到且无搜索兜底才 loading; es 挂起/搜索中时若全量已就绪,
  // 直接展示全量过滤结果, 搜索返回后无缝切换 (避免每次击键都闪 spinner)
  const loading = skills === null || (files === null && !(query.trim() && searchResults));
  const candidates = useMemo(
    () =>
      filterMentionCandidates(
        query.trim() && searchResults ? searchResults : files ?? [],
        skills ?? [],
        root,
        query,
        partners,
      ),
    [files, skills, root, query, searchResults, partners],
  );

  // 过滤词/数据变化后选中索引与滚动位置回到顶部, 避免高亮项落到不可见处
  useEffect(() => {
    setActive(0);
    if (listRef.current) listRef.current.scrollTop = 0;
  }, [query, files, skills, root, searchResults, partners]);

  const safeActive = candidates.length > 0 ? Math.min(active, candidates.length - 1) : 0;

  const pick = (c: MentionCandidate) => {
    if (c.kind === "partner" && c.agentKind) {
      onPickPartner?.(c.agentKind);
      return;
    }
    onPick(c.kind === "file"
      ? { kind: "file", title: c.title, path: c.path, meta: c.meta }
      : { kind: "skill", title: c.title, path: c.path });
  };

  // 键盘路由入口: InputBar 的 onKeyDown 拦截 ↑↓/Enter/Esc 后经此 handle 驱动
  useImperativeHandle(ref, () => ({
    move: (delta: number) => {
      const n = candidates.length;
      if (n > 0) {
        setActive((a) => (Math.min(a, n - 1) + delta + n) % n);
        setNavSeq((s) => s + 1);
      }
    },
    confirm: () => {
      const c = candidates[safeActive];
      if (c) pick(c);
    },
  }), [candidates, safeActive, pick]);

  // 分组渲染: 伙伴 → 文件 → 技能, 组间插标题
  const firstPartner = candidates.findIndex((c) => c.kind === "partner");
  const firstFile = candidates.findIndex((c) => c.kind === "file");
  const firstSkill = candidates.findIndex((c) => c.kind === "skill");
  const fileCount = candidates.filter((c) => c.kind === "file").length;

  // 键盘 ↑↓ 切换后将高亮项滚入列表可视区 (只滚动自身容器, 不牵连外层布局)
  useEffect(() => {
    if (navSeq === 0) return;
    const container = listRef.current;
    if (!container || candidates.length === 0) return;
    if (safeActive === 0) {
      container.scrollTop = 0;
      return;
    }
    const item = itemRefs.current[safeActive];
    if (!item) return;
    const cRect = container.getBoundingClientRect();
    const iRect = item.getBoundingClientRect();
    const topTarget =
      safeActive === firstFile || safeActive === firstSkill
        ? (rowRefs.current[safeActive] ?? item)
        : item;
    const topEdge = topTarget.getBoundingClientRect().top;
    if (topEdge < cRect.top) {
      container.scrollTop -= cRect.top - topEdge;
    } else if (iRect.bottom > cRect.bottom) {
      container.scrollTop += iRect.bottom - cRect.bottom;
    }
  }, [safeActive, navSeq, candidates.length, firstFile, firstSkill]);

  return (
    <div className="popover absolute bottom-full left-0 z-50 mb-2 w-[460px] p-1 view-in-soft">
      <div className="flex items-center justify-between px-2 pb-1">
        <span className="text-meta text-fg-4">
          {partners.some((p) => p.available)
            ? "召唤伙伴 / 引用文件或技能 · ↑↓ 选择, Enter 确认"
            : "引用文件或技能 · ↑↓ 选择, Enter 确认"}
        </span>
        <button
          onClick={onClose}
          className="rounded-sm p-1 text-fg-4 transition duration-fast ease-out hover:bg-hover hover:text-fg-2"
          title="关闭 (Esc)"
        >
          <X className="h-4 w-4" />
        </button>
      </div>

      {error && (
        <p className="mx-2 mb-1 flex items-center gap-1 rounded-md bg-[color-mix(in_srgb,var(--err)_10%,transparent)] px-2 py-2 text-meta text-err">
          <AlertCircle className="h-3 w-3 shrink-0" />
          {error}
        </p>
      )}

      {loading ? (
        <div className="flex h-28 items-center justify-center gap-2 text-meta text-fg-4">
          <Loader2 className="h-4 w-4 animate-spin" /> {searching ? "搜索中…" : "扫描项目文件…"}
        </div>
      ) : (
        <div ref={listRef} className="max-h-72 overflow-auto">
          {candidates.length === 0 ? (
            <div className="flex h-28 items-center justify-center text-meta text-fg-4">
              {!root ? "无项目可扫描, 请先在上方选择项目" : "没有匹配的伙伴、文件或技能"}
            </div>
          ) : (
            candidates.map((c, i) => {
              const isPartner = c.kind === "partner";
              const isFile = c.kind === "file";
              const sel = i === safeActive;
              const groupLabel =
                i === firstPartner
                  ? "伙伴 · 只读召唤"
                  : i === firstFile
                    ? `文件 · ${fileCount}`
                    : i === firstSkill
                      ? "技能"
                      : null;
              return (
                <div
                  key={`${c.kind}:${c.path}`}
                  ref={(el) => { rowRefs.current[i] = el; }}
                >
                  {groupLabel && (
                    <div className="px-2 pb-1 pt-2 text-meta font-medium text-fg-4">
                      {groupLabel}
                    </div>
                  )}
                  <button
                    ref={(el) => { itemRefs.current[i] = el; }}
                    onClick={() => { setActive(i); pick(c); }}
                    onMouseMove={(e) => {
                      const prev = lastMouseRef.current;
                      if (prev && prev.x === e.clientX && prev.y === e.clientY) return;
                      lastMouseRef.current = { x: e.clientX, y: e.clientY };
                      if (safeActive !== i) setActive(i);
                    }}
                    className={`flex w-full items-center gap-2 rounded-md px-2 py-2 text-left text-meta transition duration-fast ease-out ${
                      sel ? "bg-accent-soft" : "hover:bg-hover"
                    }`}
                    title={c.sub}
                  >
                    {isPartner && c.agentKind ? (
                      <AgentBadge kind={c.agentKind} size="sm" />
                    ) : isFile ? (
                      <FileText className="h-4 w-4 shrink-0 text-fg-4" />
                    ) : (
                      <Sparkles className="h-4 w-4 shrink-0 text-accent" />
                    )}
                    <span className="min-w-0 flex-1">
                      <span className={`block truncate font-medium ${sel ? "text-fg" : "text-fg-2"}`}>
                        {c.title}
                      </span>
                      <span className="block truncate text-meta text-fg-4">{c.sub}</span>
                    </span>
                    {isPartner && (
                      <span className="inline-flex shrink-0 items-center gap-1 rounded bg-fg/[0.05] px-1.5 py-0.5 text-[10px] text-fg-3">
                        <Lock className="h-2.5 w-2.5" />
                        只读
                      </span>
                    )}
                  </button>
                </div>
              );
            })
          )}
        </div>
      )}
    </div>
  );
}
