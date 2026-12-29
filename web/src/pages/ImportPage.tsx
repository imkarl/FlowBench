import { useEffect, useRef, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { ExternalLink } from 'lucide-react';
import { api } from '../api';
import { ConfirmDialog } from '../components/ConfirmDialog';
import { ImagePreviewProvider } from '../components/ImagePreviewProvider';
import { ColumnsStep } from '../components/import/ColumnsStep';
import { CommitStep } from '../components/import/CommitStep';
import { DuplicatesStep } from '../components/import/DuplicatesStep';
import { IncompleteStep } from '../components/import/IncompleteStep';
import { ReviewStep } from '../components/import/ReviewStep';
import { RowsStep } from '../components/import/RowsStep';
import { SourceStep } from '../components/import/SourceStep';
import { useToast } from '../components/ToastProvider';
import { PageHeader, Skeleton } from '../components/ui';
import type { ImportDetail, ImportSheetConfig, ImportStep } from '../types';
import {
  availableSteps,
  isBusy,
  isConfigured,
  needsDuplicateDecision,
  needsIncompleteDecision,
  needsReview,
  STEPS,
} from '../utils/imports';

export function ImportPage() {
  const { id } = useParams();
  if (!id) {
    return (
      <div className="space-y-4">
        <PageHeader title="从飞书表格导入" />
        <SourceStep />
      </div>
    );
  }
  return <ImportSessionView key={id} id={id} />;
}

function ImportSessionView({ id }: { id: string }) {
  const query = useQuery({
    queryKey: ['import', id],
    queryFn: () => api.getImport(id),
    // Live events drive updates; this only covers a dropped event stream.
    refetchInterval: (q) => (q.state.data && isBusy(q.state.data) ? 3000 : false),
  });
  if (query.isError && !query.data) {
    return (
      <div className="fb-card space-y-3 p-5 text-[13px]">
        <p className="text-danger [overflow-wrap:anywhere]">{query.error.message}</p>
        <Link to="/import" className="fb-btn-secondary">
          重新开始
        </Link>
      </div>
    );
  }
  if (!query.data) return <Skeleton rows={6} />;
  return <ImportWizard detail={query.data} />;
}

function ImportWizard({ detail }: { detail: ImportDetail }) {
  const { session, rows } = detail;
  const id = session.id;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { pushToast } = useToast();
  const [configs, setConfigs] = useState<ImportSheetConfig[]>(session.configs);
  const [confirmDiscard, setConfirmDiscard] = useState(false);

  const apply = (next: ImportDetail) => queryClient.setQueryData(['import', id], next);
  const refresh = () => void queryClient.invalidateQueries({ queryKey: ['import', id] });

  const updateMut = useMutation({
    // One at a time, so that the last change is also the one that is kept.
    scope: { id: `import-${id}` },
    mutationFn: (body: Parameters<typeof api.updateImport>[1]) => api.updateImport(id, body),
    onSuccess: apply,
    onError: (e: Error) => pushToast('error', '保存失败', e.message),
  });
  const rowsMut = useMutation({
    mutationFn: (body: Parameters<typeof api.updateImportRows>[1]) =>
      api.updateImportRows(id, body),
    onSuccess: apply,
    onError: (e: Error) => pushToast('error', '保存失败', e.message),
  });
  const scanMut = useMutation({
    mutationFn: async () => {
      await api.updateImport(id, { configs });
      return api.scanImport(id);
    },
    onSuccess: (next) => {
      saved.current = configs;
      apply(next);
      void queryClient.invalidateQueries({ queryKey: ['import-sheet', id] });
      if (next.document_changed) {
        pushToast('warning', '表格在预览后有改动', '已按最新内容列出问题，请重新确认');
      }
      window.scrollTo({ top: 0 });
    },
    onError: (e: Error) => pushToast('error', '读取问题失败', e.message),
  });
  const enrichMut = useMutation({
    mutationFn: async (rowIds: string[] | undefined) => {
      const next = await api.startImportEnrich(id, rowIds);
      return next.session.step === 'review' ? next : api.updateImport(id, { step: 'review' });
    },
    onSuccess: apply,
    onError: (e: Error) => pushToast('error', '无法开始补全', e.message),
  });
  const cancelMut = useMutation({
    mutationFn: () => api.cancelImportEnrich(id),
    onSuccess: apply,
    onError: (e: Error) => pushToast('error', '停止补全失败', e.message),
  });
  const commitMut = useMutation({
    mutationFn: () => api.commitImport(id),
    onSuccess: (next) => {
      apply(next);
      void queryClient.invalidateQueries({ queryKey: ['work-items'] });
      void queryClient.invalidateQueries({ queryKey: ['imports'] });
      if (next.failed > 0) {
        pushToast('warning', `${next.failed} 条导入失败`, '其余已导入，可以重试失败的问题');
      } else {
        pushToast('success', `已导入 ${next.created_ids.length} 个任务`);
      }
    },
    onError: (e: Error) => {
      // New duplicates move the import back a step on the server.
      refresh();
      pushToast('error', '没有导入', e.message);
    },
  });
  const discardMut = useMutation({
    mutationFn: () => api.discardImport(id),
    onSuccess: () => {
      queryClient.removeQueries({ queryKey: ['import', id] });
      void queryClient.invalidateQueries({ queryKey: ['imports'] });
      navigate('/import');
    },
    onError: (e: Error) => pushToast('error', '放弃导入失败', e.message),
  });

  // Column choices are saved shortly after each change, so a reload does not lose them.
  const saved = useRef(session.configs);
  const save = updateMut.mutate;
  useEffect(() => {
    if (configs === saved.current || session.finished_at) return;
    const timer = setTimeout(() => {
      saved.current = configs;
      save({ configs });
    }, 600);
    return () => clearTimeout(timer);
  }, [configs, save, session.finished_at]);

  const steps = availableSteps(rows);
  const step: ImportStep = session.finished_at
    ? 'commit'
    : steps.includes(session.step)
      ? session.step
      : // Its last row was decided elsewhere; continue with what comes next.
        (steps.find((s) => order(s) > order(session.step)) ?? 'commit');
  const position = steps.indexOf(step);
  const locked = rows.some((r) => r.imported);
  const goTo = (next: ImportStep) => {
    updateMut.mutate({ step: next });
    window.scrollTo({ top: 0 });
  };

  const pending = rowsMut.isPending || updateMut.isPending || enrichMut.isPending;
  const stepProps = {
    detail,
    pending: rowsMut.isPending || enrichMut.isPending,
    updateRows: rowsMut.mutate,
  };
  const toImport = rows.filter((r) => !r.skipped && !r.imported);
  const toEnrich = rows.filter(
    (r) =>
      needsReview(r) &&
      r.enrichment.review === 'pending' &&
      r.enrichment.status !== 'succeeded',
  );

  const forward = (): { label: string; disabled: boolean; note?: string; run: () => void } => {
    const next = steps[position + 1];
    const continueLabel = `下一步：${STEPS.find((s) => s.id === next)?.label}`;
    switch (step) {
      case 'columns':
        return {
          label: scanMut.isPending ? '读取中...' : '下一步：确认问题',
          disabled: scanMut.isPending || configs.length === 0 || !configs.every(isConfigured),
          note:
            configs.length === 0
              ? '请勾选要导入的工作表'
              : !configs.every(isConfigured)
                ? '每个勾选的工作表都要设置标题或正文列'
                : undefined,
          run: () => scanMut.mutate(),
        };
      case 'duplicates': {
        const left = rows.filter(
          (r) => needsDuplicateDecision(r) && r.duplicate_action === 'pending',
        ).length;
        return {
          label: continueLabel,
          disabled: pending || left > 0,
          note: left > 0 ? `还有 ${left} 条没有选择` : undefined,
          run: () => goTo(next),
        };
      }
      case 'incomplete': {
        const left = rows.filter(
          (r) => needsIncompleteDecision(r) && r.incomplete_action === 'pending',
        ).length;
        const start = toEnrich.length > 0 && !detail.enriching;
        return {
          label: start ? `开始补全 ${toEnrich.length} 条` : continueLabel,
          disabled: pending || left > 0,
          note: left > 0 ? `还有 ${left} 条没有选择` : undefined,
          run: () => (start ? enrichMut.mutate(undefined) : goTo(next)),
        };
      }
      case 'review': {
        const left = rows.filter((r) => needsReview(r) && r.enrichment.review === 'pending').length;
        return {
          label: continueLabel,
          disabled: pending || left > 0,
          note: left > 0 ? `还有 ${left} 条没有审核` : undefined,
          run: () => goTo(next),
        };
      }
      case 'commit':
        return {
          label: commitMut.isPending
            ? '导入中...'
            : `导入 ${toImport.length} 个任务${session.start_mode === 'queue' ? '并开始执行' : ''}`,
          disabled:
            pending ||
            commitMut.isPending ||
            toImport.length === 0 ||
            toImport.some((r) => r.blocking_reason),
          run: () => commitMut.mutate(),
        };
      default:
        return {
          label: continueLabel,
          disabled: pending || !rows.some((r) => r.selected),
          run: () => goTo(next),
        };
    }
  };
  const primary = forward();

  return (
    <ImagePreviewProvider>
      <div className="space-y-4">
        <PageHeader title="从飞书表格导入">
          <a
            href={session.doc_url}
            target="_blank"
            rel="noreferrer"
            title={session.doc_title || undefined}
            className="fb-link inline-flex min-w-0 max-w-md items-center gap-1 text-[13px]"
          >
            <span className="truncate">{session.doc_title || '打开表格'}</span>
            <ExternalLink className="h-3 w-3 shrink-0" />
          </a>
          {!session.finished_at && !locked && (
            <button
              type="button"
              onClick={() => setConfirmDiscard(true)}
              className="fb-btn-ghost"
            >
              放弃导入
            </button>
          )}
        </PageHeader>

        {!session.finished_at && (
          <ol aria-label="导入步骤" className="flex flex-wrap gap-1 text-[13px]">
            {steps.map((s, i) => (
              <li key={s}>
                <button
                  type="button"
                  aria-current={s === step ? 'step' : undefined}
                  disabled={i >= position || locked || pending}
                  onClick={() => goTo(s)}
                  className={`rounded-lg px-3 py-1.5 transition-colors ${
                    s === step
                      ? 'bg-raised font-medium text-fg'
                      : i < position
                        ? 'text-muted hover:text-fg'
                        : 'text-faint'
                  }`}
                >
                  {i + 1}. {STEPS.find((x) => x.id === s)?.label}
                </button>
              </li>
            ))}
          </ol>
        )}

        {step === 'columns' && (
          <ColumnsStep session={session} configs={configs} onChange={setConfigs} />
        )}
        {step === 'rows' && <RowsStep {...stepProps} />}
        {step === 'duplicates' && <DuplicatesStep {...stepProps} />}
        {step === 'incomplete' && (
          <IncompleteStep
            {...stepProps}
            updateSpec={(enrich_spec, enrich_fallback_specs) =>
              updateMut.mutate({ enrich_spec, enrich_fallback_specs })
            }
          />
        )}
        {step === 'review' && (
          <ReviewStep
            {...stepProps}
            startEnrich={(rowIds) => enrichMut.mutate(rowIds)}
            cancelEnrich={() => cancelMut.mutate()}
          />
        )}
        {step === 'commit' && (
          <CommitStep
            detail={detail}
            pending={pending || commitMut.isPending}
            setStartMode={(start_mode) => updateMut.mutate({ start_mode })}
            goTo={goTo}
          />
        )}

        <div className="sticky bottom-20 z-20 flex flex-wrap items-center justify-end gap-3 rounded-xl border border-line-strong bg-raised px-4 py-2.5 shadow-2xl shadow-black/50 sm:bottom-4">
          {session.finished_at ? (
            <>
              <Link to="/import" className="fb-btn-ghost">
                继续导入
              </Link>
              <Link to="/" className="fb-btn-primary">
                查看任务列表
              </Link>
            </>
          ) : (
            <>
              {primary.note && <span className="text-[13px] text-muted">{primary.note}</span>}
              {position > 0 && !locked && (
                <button
                  type="button"
                  disabled={pending || commitMut.isPending}
                  onClick={() => goTo(steps[position - 1])}
                  className="fb-btn-ghost"
                >
                  上一步
                </button>
              )}
              <button
                type="button"
                disabled={primary.disabled}
                onClick={primary.run}
                className="fb-btn-primary"
              >
                {primary.label}
              </button>
            </>
          )}
        </div>
      </div>
      <ConfirmDialog
        open={confirmDiscard}
        title="放弃这次导入？"
        confirmLabel="放弃导入"
        pending={discardMut.isPending}
        onConfirm={() => discardMut.mutate()}
        onClose={() => setConfirmDiscard(false)}
      >
        已做的选择、下载的图片和补全结果都会删除。飞书表格不受影响。
      </ConfirmDialog>
    </ImagePreviewProvider>
  );
}

function order(step: ImportStep): number {
  return STEPS.findIndex((s) => s.id === step);
}
