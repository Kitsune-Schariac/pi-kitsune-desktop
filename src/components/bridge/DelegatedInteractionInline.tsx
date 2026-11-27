// 卡片/群聊气泡就地内嵌委派交互组件:
// - 承接可写委派 (BridgeExecute) 与群聊单点可写 (RoomSingleWrite) 的 PermissionRequest 与 UserPromptRequest；
// - 绝不弹出全局模态框抢夺主输入焦点，保持多卡片并行可读可批；
// - 等待用户点击审批期间，Rust 端净执行超时自动暂停。
import { useState } from "react";
import { Check, ChevronDown, ChevronRight, ShieldAlert, X } from "lucide-react";
import type { PermissionRequest, UserPromptRequest } from "../../lib/agent";
import { useBridgeStore } from "../../store/bridge";
import { GuidedPromptCard } from "../composer/GuidedPromptCard";
import { Badge, Button } from "../ui";

function formatPreview(input: unknown): string {
  if (input == null) return "";
  if (typeof input === "string") return input;
  if (typeof input === "object") {
    const rec = input as Record<string, unknown>;
    if (typeof rec.command === "string" && rec.command.trim()) {
      return rec.cwd ? `${rec.command}\n(cwd: ${String(rec.cwd)})` : rec.command;
    }
    if (typeof rec.path === "string" && rec.path.trim()) {
      return rec.path;
    }
  }
  try {
    return JSON.stringify(input, null, 2);
  } catch {
    return String(input);
  }
}

export function DelegatedInteractionInline({
  permissions,
  prompts,
}: {
  permissions: PermissionRequest[];
  prompts: UserPromptRequest[];
}) {
  const respondPermission = useBridgeStore((s) => s.respondDelegatedPermission);
  const respondPrompt = useBridgeStore((s) => s.respondDelegatedPrompt);

  if (permissions.length === 0 && prompts.length === 0) {
    return null;
  }

  return (
    <div className="space-y-2" aria-label="委派人工审批与提问区">
      {permissions.map((req) => (
        <InlinePermissionCard
          key={req.id}
          request={req}
          onAllow={(optionId) => void respondPermission(req, true, { optionId })}
          onDeny={() => void respondPermission(req, false)}
        />
      ))}
      {prompts.map((req, idx) => (
        <div
          key={req.id}
          className="overflow-hidden rounded-md border border-line-2 bg-well/60 p-3 space-y-2"
        >
          <div className="flex flex-wrap items-center gap-2 text-meta text-fg-2">
            <ShieldAlert className="h-[14px] w-[14px] shrink-0 text-warn" />
            <span className="font-medium text-fg">
              {req.origin?.routeLabel ?? "委派伙伴"} 需要你的决定
            </span>
            <Badge tone="warn">等待中（已暂停超时）</Badge>
          </div>
          <GuidedPromptCard
            request={req}
            queueCount={prompts.length - idx}
            escapeBlocked={true}
            onSubmit={(resp) => void respondPrompt(req, resp)}
            onCancel={() => void respondPrompt(req, { action: "cancel", reason: "用户取消了委派提问" })}
          />
        </div>
      ))}
    </div>
  );
}

function InlinePermissionCard({
  request,
  onAllow,
  onDeny,
}: {
  request: PermissionRequest;
  onAllow: (optionId?: string) => void;
  onDeny: () => void;
}) {
  const [showDetail, setShowDetail] = useState(true);
  const preview = formatPreview(request.input);
  const allowOptions = request.options.filter(
    (o) => !o.kind.startsWith("reject") && o.id !== "decline" && o.id !== "deny" && o.id !== "denied",
  );

  return (
    <div className="rounded-md border border-[color-mix(in_srgb,var(--warn)_40%,var(--edge))] bg-[color-mix(in_srgb,var(--warn)_6%,var(--card))] p-3 space-y-2">
      <div className="flex flex-wrap items-center gap-2">
        <ShieldAlert className="h-[14px] w-[14px] shrink-0 text-warn" />
        <span className="text-label font-semibold text-fg">
          {request.origin?.routeLabel ?? "委派伙伴"} 请求执行权限
        </span>
        <Badge tone="warn">{request.toolName}</Badge>
        <span className="ml-auto text-meta text-fg-4">等待审批（超时已暂停）</span>
      </div>

      {request.description && (
        <p className="text-label text-fg-2 break-words">{request.description}</p>
      )}

      {preview && (
        <div className="space-y-1">
          <button
            type="button"
            onClick={() => setShowDetail((v) => !v)}
            className="inline-flex items-center gap-1 text-meta text-fg-3 hover:text-fg"
          >
            {showDetail ? (
              <ChevronDown className="h-3 w-3" />
            ) : (
              <ChevronRight className="h-3 w-3" />
            )}
            <span>参数详情</span>
          </button>
          {showDetail && (
            <pre className="max-h-36 overflow-auto rounded bg-well px-3 py-2 font-mono text-meta text-fg-2 whitespace-pre-wrap break-all">
              {preview}
            </pre>
          )}
        </div>
      )}

      <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
        <Button size="sm" onClick={onDeny}>
          <X className="h-3 w-3" />
          拒绝
        </Button>
        {allowOptions.length > 0 ? (
          allowOptions.slice(0, 2).map((opt, idx) => (
            <Button
              key={opt.id}
              size="sm"
              variant={idx === 0 ? "primary" : "subtle"}
              onClick={() => onAllow(opt.id)}
            >
              <Check className="h-3 w-3" />
              {opt.label}
            </Button>
          ))
        ) : (
          <Button size="sm" variant="primary" onClick={() => onAllow()}>
            <Check className="h-3 w-3" />
            允许执行
          </Button>
        )}
      </div>
    </div>
  );
}
