import { useRef, useState } from 'react';
import { useMutation } from '@tanstack/react-query';
import { api } from '../../api';
import type { PromptTemplates, StageKind } from '../../types';
import { ConfirmDialog } from '../ConfirmDialog';
import { Modal } from '../Modal';
import { useToast } from '../ToastProvider';
import { Disclosure, Tabs } from '../ui';

type TemplateKey = keyof PromptTemplates;

const TEMPLATES: Array<{ id: TemplateKey; label: string; hint: string; stage: StageKind }> = [
  { id: 'analysis', label: '分析', hint: '定位根因，识别需求歧义', stage: 'analysis' },
  { id: 'plan', label: '规划', hint: '输出改动计划和验证方案', stage: 'plan' },
  { id: 'implement', label: '实现', hint: '在隔离 Worktree 中编码', stage: 'implement' },
  { id: 'verify', label: '验证', hint: '审查改动，起草 PR 与 Issue 回复', stage: 'verify' },
  { id: 'integrate', label: '合入', hint: '处理冲突并复验', stage: 'integrate' },
  {
    id: 'global_guardrails',
    label: '通用约束',
    hint: '注入每个阶段：安全边界、进度上报和提问的格式',
    stage: 'analysis',
  },
];

const VARIABLE_GROUPS: Array<{ group: string; items: string[] }> = [
  {
    group: '任务',
    items: [
      '{{GLOBAL_GUARDRAILS}}',
      '{{issue.source_kind}}',
      '{{issue.display_ref}}',
      '{{issue.number}}',
      '{{issue.title}}',
      '{{issue.body}}',
      '{{issue.labels | join(", ")}}',
    ],
  },
  {
    group: '仓库与 Worktree',
    items: [
      '{{repo.full_name}}',
      '{{repo.default_branch}}',
      '{{repo.conventions_summary}}',
      '{{repo.commit_conventions}}',
      '{{workspace.worktree_path}}',
      '{{workspace.branch_name}}',
      '{{workspace.progress_file}}',
    ],
  },
  {
    group: '阶段交接与合入',
    items: [
      '{{handoff.analysis}}',
      '{{handoff.plan}}',
      '{{handoff.implement}}',
      '{{handoff.user_decisions}}',
      '{{handoff.last_verify_failure}}',
      '{{integration.strategy}}',
      '{{integration.target_branch}}',
      '{{integration.target_ref}}',
      '{{integration.had_conflicts}}',
      '{{integration.conflict_files | join(", ")}}',
    ],
  },
];

interface PromptsPanelProps {
  draft: PromptTemplates;
  onChange: (updater: (prev: PromptTemplates) => PromptTemplates) => void;
  onReset: (templates: PromptTemplates) => void;
}

export function PromptsPanel({ draft, onChange, onReset }: PromptsPanelProps) {
  const { pushToast } = useToast();
  const editorRef = useRef<HTMLTextAreaElement | null>(null);
  const [active, setActive] = useState<TemplateKey>('analysis');
  const [showVariables, setShowVariables] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);

  const template = TEMPLATES.find((t) => t.id === active)!;
  const value = draft[active] ?? '';
  const setValue = (next: string) => onChange((prev) => ({ ...prev, [active]: next }));

  const previewMut = useMutation({
    mutationFn: () => api.renderPromptPreview({ stage: template.stage, templates: draft }),
    onError: (e: Error) => pushToast('error', '模板有误，无法预览', e.message),
  });
  const resetMut = useMutation({
    mutationFn: api.resetPromptSettings,
    onSuccess: (templates) => {
      setConfirmReset(false);
      onReset(templates);
      pushToast('success', '已恢复默认提示词');
    },
    onError: (e: Error) => pushToast('error', '恢复失败', e.message),
  });

  const insert = (variable: string) => {
    const el = editorRef.current;
    const start = el?.selectionStart ?? value.length;
    const end = el?.selectionEnd ?? value.length;
    setValue(value.slice(0, start) + variable + value.slice(end));
    window.requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(start + variable.length, start + variable.length);
    });
  };

  const copyPreview = async () => {
    try {
      await navigator.clipboard.writeText(previewMut.data?.rendered ?? '');
      pushToast('success', '已复制预览内容');
    } catch {
      pushToast('error', '复制失败');
    }
  };

  return (
    <div className="space-y-3">
      <div className="fb-card overflow-hidden">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-line px-2 py-1.5">
          <Tabs<TemplateKey>
            label="提示词模板"
            items={TEMPLATES}
            value={active}
            onChange={setActive}
          />
          <div className="flex gap-1">
            <button type="button" onClick={() => setConfirmReset(true)} className="fb-btn-ghost">
              恢复默认…
            </button>
            <button
              type="button"
              disabled={previewMut.isPending}
              onClick={() => previewMut.mutate()}
              className="fb-btn-secondary"
            >
              {previewMut.isPending ? '渲染中...' : '预览'}
            </button>
          </div>
        </div>
        <p className="border-b border-line px-4 py-2 text-xs text-faint">{template.hint}</p>
        <textarea
          ref={editorRef}
          aria-label={`${template.label}提示词`}
          value={value}
          onChange={(e) => setValue(e.target.value)}
          spellCheck={false}
          className="block h-[58vh] w-full resize-y bg-canvas p-4 font-mono text-xs leading-relaxed text-fg outline-none"
        />
      </div>

      <Disclosure
        open={showVariables}
        onToggle={() => setShowVariables((v) => !v)}
        title="可用变量"
      >
        <div className="fb-card space-y-3 p-4">
          {VARIABLE_GROUPS.map((g) => (
            <div key={g.group}>
              <div className="mb-1.5 text-xs text-faint">{g.group}</div>
              <div className="flex flex-wrap gap-1.5">
                {g.items.map((v) => (
                  <button
                    key={v}
                    type="button"
                    title="插入到光标处"
                    onClick={() => insert(v)}
                    className="fb-chip font-mono hover:bg-line hover:text-fg"
                  >
                    {v}
                  </button>
                ))}
              </div>
            </div>
          ))}
        </div>
      </Disclosure>

      <Modal
        open={Boolean(previewMut.data)}
        onClose={() => previewMut.reset()}
        title={`预览：${template.label}`}
        size="lg"
      >
        <div className="space-y-3">
          <p className="text-xs text-faint">用示例 Issue #42 填充变量后的完整提示词</p>
          <pre className="fb-inset max-h-[60vh] overflow-auto whitespace-pre-wrap break-words p-4 font-mono text-xs leading-relaxed text-muted">
            {previewMut.data?.rendered}
          </pre>
          <div className="flex justify-end">
            <button type="button" onClick={() => void copyPreview()} className="fb-btn-secondary">
              复制
            </button>
          </div>
        </div>
      </Modal>

      <ConfirmDialog
        open={confirmReset}
        title="恢复全部默认提示词？"
        confirmLabel="恢复默认"
        pendingLabel="恢复中..."
        pending={resetMut.isPending}
        onConfirm={() => resetMut.mutate()}
        onClose={() => setConfirmReset(false)}
      >
        <p>所有阶段的提示词和通用约束都会还原，你的改动会丢失。</p>
      </ConfirmDialog>
    </div>
  );
}
