import { useMemo } from "react";
import { Folder } from "lucide-react";
import { useProjectsStore, pathEq } from "../store/projects";
import { parseSessionTs } from "../lib/projectGroups";

export function EmptyState({ selected, onSelect }: { selected: string; onSelect: (path: string) => void }) {
  const projects = useProjectsStore((s) => s.projects);
  const recent = useMemo(() => projects.filter((p) => !p.removed)
    .map((p) => ({
      project: p,
      last: p.sessions.reduce((latest, s) => Math.max(latest, s.mtime_ms ?? parseSessionTs(s.timestamp) ?? 0), 0),
    }))
    .sort((a, b) => b.last - a.last).slice(0, 3), [projects]);

  return (
    <>
      <h1 className="empty-greeting">今天想做些什么？</h1>
      {recent.length > 0 && (
        <div className="empty-recent">
          <span className="shrink-0 text-label text-fg-3">最近项目</span>
          {recent.map(({ project }) => (
            <button key={project.path} title={project.path}
              aria-pressed={pathEq(selected, project.path)}
              onClick={() => onSelect(project.path)}>
              <Folder className="h-4 w-4 shrink-0" />
              <span className="truncate">{project.display_name}</span>
            </button>
          ))}
        </div>
      )}
    </>
  );
}
