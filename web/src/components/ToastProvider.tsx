import React, { createContext, useCallback, useContext, useState } from 'react';
import {
  AlertTriangle,
  CheckCircle2,
  Info,
  X,
  XCircle,
  type LucideIcon,
} from 'lucide-react';

export type ToastTone = 'info' | 'success' | 'warning' | 'error';

export interface ToastAction {
  label: string;
  onClick: () => void;
}

interface ToastItem {
  id: number;
  tone: ToastTone;
  title: string;
  detail?: string;
  action?: ToastAction;
}

interface ToastContextValue {
  pushToast: (tone: ToastTone, title: string, detail?: string, action?: ToastAction) => void;
}

const ToastContext = createContext<ToastContextValue>({
  pushToast: () => {},
});

const TONE_STYLE: Record<ToastTone, { icon: LucideIcon; cls: string }> = {
  info: { icon: Info, cls: 'text-accent' },
  success: { icon: CheckCircle2, cls: 'text-ok' },
  warning: { icon: AlertTriangle, cls: 'text-warn' },
  error: { icon: XCircle, cls: 'text-danger' },
};

let seq = 1;

export function ToastProvider({ children }: { children: React.ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const dismiss = useCallback((id: number) => {
    setToasts((prev) => prev.filter((t) => t.id !== id));
  }, []);

  const pushToast = useCallback(
    (tone: ToastTone, title: string, detail?: string, action?: ToastAction) => {
      const id = seq++;
      setToasts((prev) => [...prev.slice(-2), { id, tone, title, detail, action }]);
      window.setTimeout(() => dismiss(id), action ? 6500 : 4800);
    },
    [dismiss],
  );

  return (
    <ToastContext.Provider value={{ pushToast }}>
      {children}
      <div
        aria-live="polite"
        className="pointer-events-none fixed bottom-20 right-4 z-[60] flex w-[calc(100%-2rem)] max-w-sm flex-col gap-2 sm:bottom-4"
      >
        {toasts.map((t) => {
          const { icon: Icon, cls } = TONE_STYLE[t.tone];
          return (
            <div
              key={t.id}
              className="pointer-events-auto flex items-start gap-3 rounded-xl border border-line-strong bg-raised px-3.5 py-3 shadow-2xl shadow-black/50 animate-fb-rise"
            >
              <Icon className={`mt-0.5 h-4 w-4 shrink-0 ${cls}`} />
              <div className="min-w-0 flex-1 text-[13px]">
                <div className="font-medium text-fg">{t.title}</div>
                {t.detail && (
                  <div className="mt-0.5 line-clamp-3 break-words text-xs text-muted">
                    {t.detail}
                  </div>
                )}
                {t.action && (
                  <button
                    type="button"
                    onClick={() => {
                      t.action?.onClick();
                      dismiss(t.id);
                    }}
                    className="fb-link mt-1.5 text-[13px] font-medium"
                  >
                    {t.action.label}
                  </button>
                )}
              </div>
              <button
                type="button"
                onClick={() => dismiss(t.id)}
                className="rounded-md p-0.5 text-faint transition-colors hover:text-fg"
                aria-label="关闭提示"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          );
        })}
      </div>
    </ToastContext.Provider>
  );
}

// eslint-disable-next-line react-refresh/only-export-components
export function useToast() {
  return useContext(ToastContext);
}
