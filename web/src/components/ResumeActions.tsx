import { useState } from 'react';
import { Check, Copy, SquareTerminal } from 'lucide-react';
import { useToast } from './ToastProvider';

interface ResumeActionsProps {
  command?: string | null;
  onOpenTerminal?: () => void;
}

/** Lets the user take over the agent session in their own terminal. */
export function ResumeActions({ command, onOpenTerminal }: ResumeActionsProps) {
  const [copied, setCopied] = useState(false);
  const { pushToast } = useToast();

  if (!command) return null;

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(command);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1800);
    } catch {
      pushToast('error', '复制失败', command);
    }
  };

  return (
    <div className="flex items-center">
      {onOpenTerminal && (
        <button type="button" onClick={onOpenTerminal} title={command} className="fb-btn-ghost">
          <SquareTerminal className="h-3.5 w-3.5" />
          在终端继续
        </button>
      )}
      <button
        type="button"
        onClick={() => void handleCopy()}
        aria-label="复制终端恢复命令"
        title={`复制恢复命令：${command}`}
        className="fb-icon-btn"
      >
        {copied ? <Check className="h-3.5 w-3.5 text-ok" /> : <Copy className="h-3.5 w-3.5" />}
      </button>
    </div>
  );
}
