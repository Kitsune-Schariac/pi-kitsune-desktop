// 顶层 React ErrorBoundary: 兜住未捕获渲染异常，杜绝整窗无声白屏。
// React 19 的错误边界仍必须通过 class 组件的 getDerivedStateFromError / componentDidCatch 实现。
import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertCircle, ArrowLeft, RefreshCw, RotateCcw } from "lucide-react";
import { useRoomsStore } from "../store/rooms";
import { Button } from "./ui";

interface Props {
  children: ReactNode;
}

interface State {
  error: Error | null;
  componentStack: string | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null, componentStack: null };

  static getDerivedStateFromError(error: Error): Partial<State> {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("[ErrorBoundary] 未捕获的界面渲染异常:", error, info.componentStack);
    this.setState({ componentStack: info.componentStack ?? null });
  }

  private handleReset = () => {
    this.setState({ error: null, componentStack: null });
  };

  private handleExitRoomAndReset = () => {
    useRoomsStore.getState().closeActiveRoom();
    this.setState({ error: null, componentStack: null });
  };

  render() {
    const { error, componentStack } = this.state;
    if (!error) return this.props.children;

    return (
      <div className="fixed inset-0 z-50 flex items-center justify-center bg-bg p-6 text-fg">
        <div className="w-[560px] max-w-full space-y-4 rounded-xl border border-edge bg-card p-6 shadow-lg">
          <div className="flex items-start gap-3">
            <div className="grid h-9 w-9 shrink-0 place-items-center rounded-md bg-[color-mix(in_srgb,var(--err)_12%,transparent)] text-err">
              <AlertCircle className="h-5 w-5" />
            </div>
            <div className="min-w-0 flex-1 space-y-1">
              <h1 className="text-lead font-semibold text-fg">界面渲染出现异常</h1>
              <p className="text-body text-fg-3">
                已拦截本次渲染崩溃以避免白屏，你可以退回主视图重试或刷新窗口。
              </p>
            </div>
          </div>

          <div className="rounded-md border border-[color-mix(in_srgb,var(--err)_30%,var(--edge))] bg-well px-3 py-2 font-mono text-label text-err break-words">
            {error.message || String(error)}
          </div>

          {(error.stack || componentStack) && (
            <details className="rounded-md border border-line bg-well px-3 py-2 text-meta text-fg-3">
              <summary className="cursor-pointer select-none font-medium text-fg-2">
                查看调用栈详情
              </summary>
              <pre className="mt-2 max-h-48 overflow-auto whitespace-pre-wrap break-all font-mono text-meta text-fg-4">
                {error.stack}
                {componentStack ? `\n\nComponent Stack:${componentStack}` : ""}
              </pre>
            </details>
          )}

          <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
            <Button onClick={this.handleExitRoomAndReset}>
              <ArrowLeft className="h-4 w-4" />
              返回主视图
            </Button>
            <Button onClick={this.handleReset}>
              <RotateCcw className="h-4 w-4" />
              尝试恢复
            </Button>
            <Button variant="primary" onClick={() => window.location.reload()}>
              <RefreshCw className="h-4 w-4" />
              刷新窗口
            </Button>
          </div>
        </div>
      </div>
    );
  }
}
