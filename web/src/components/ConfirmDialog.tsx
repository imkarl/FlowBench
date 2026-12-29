import type { ReactNode } from 'react';
import { LoaderCircle } from 'lucide-react';
import { Modal } from './Modal';

interface ConfirmDialogProps {
  open: boolean;
  title: string;
  confirmLabel: string;
  pendingLabel?: string;
  pending?: boolean;
  tone?: 'danger' | 'primary';
  onConfirm: () => void;
  onClose: () => void;
  children?: ReactNode;
}

export function ConfirmDialog({
  open,
  title,
  confirmLabel,
  pendingLabel = confirmLabel,
  pending = false,
  tone = 'danger',
  onConfirm,
  onClose,
  children,
}: ConfirmDialogProps) {
  return (
    <Modal
      open={open}
      onClose={() => {
        if (!pending) onClose();
      }}
      size="sm"
      title={title}
    >
      <div className="space-y-5">
        <div className="space-y-3 text-[13px] leading-relaxed text-muted">{children}</div>
        <div className="flex justify-end gap-2">
          <button
            type="button"
            data-autofocus
            disabled={pending}
            onClick={onClose}
            className="fb-btn-secondary"
          >
            取消
          </button>
          <button
            type="button"
            disabled={pending}
            onClick={onConfirm}
            className={tone === 'primary' ? 'fb-btn-primary' : 'fb-btn-danger'}
          >
            {pending && <LoaderCircle className="h-3.5 w-3.5 animate-spin" />}
            {pending ? pendingLabel : confirmLabel}
          </button>
        </div>
      </div>
    </Modal>
  );
}
