import { Copy } from 'lucide-react';
import { useToast } from './ToastProvider';

/** `label` names what is copied, e.g. "分支名". */
export function CopyButton({ label, text }: { label: string; text: string }) {
  const { pushToast } = useToast();
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      pushToast('success', `已复制${label}`);
    } catch {
      pushToast('error', '复制失败');
    }
  };
  return (
    <button
      type="button"
      aria-label={`复制${label}`}
      title={`复制${label}`}
      onClick={() => void copy()}
      className="fb-icon-btn h-6 w-6"
    >
      <Copy className="h-3.5 w-3.5" />
    </button>
  );
}
