import type {
  AgentCatalogEntry,
  AgentCooldown,
  AppNotification,
  BatchActionResult,
  BatchArchiveResult,
  BatchDeleteResult,
  BatchUnarchiveResult,
  BuiltAgentCommand,
  CreateRepositoryPayload,
  DetectedSystemProxy,
  DoctorReport,
  FeishuStatus,
  GeneralSettings,
  HealthResponse,
  ImportDetail,
  ImportSession,
  ImportSheetConfig,
  ImportStartMode,
  ImportStep,
  NotificationKind,
  NotificationSettings,
  NotificationsListResponse,
  PipelineConfig,
  PromptTemplates,
  Repository,
  ResumeTarget,
  RunLogsResponse,
  SearchIssuesResponse,
  ServerSettings,
  ServiceStatus,
  SheetData,
  SheetIdentity,
  SheetStatus,
  StageAgentSpec,
  StageKind,
  UpdateImportRowsPayload,
  UpdateRepositoryPayload,
  UploadedImage,
  WaitExternalPayload,
  WorkItem,
  WorkItemCleanupResult,
  WorkItemCommits,
  WorkItemDetail,
  WorktreeDiff,
} from './types';

export class ApiClientError extends Error {
  status: number;
  code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

const TOKEN_STORAGE_KEY = 'flowbench_bearer_token';

export function getStoredAuthToken(): string | null {
  try {
    return window.localStorage.getItem(TOKEN_STORAGE_KEY);
  } catch {
    return null;
  }
}

export function setStoredAuthToken(token: string | null) {
  try {
    if (token && token.trim()) {
      window.localStorage.setItem(TOKEN_STORAGE_KEY, token.trim());
    } else {
      window.localStorage.removeItem(TOKEN_STORAGE_KEY);
    }
  } catch {
    // ignore storage errors
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = new Headers(init?.headers);
  if (init?.body && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }
  const token = getStoredAuthToken();
  if (token) {
    headers.set('Authorization', `Bearer ${token}`);
  }

  const resp = await fetch(`/api/v1${path}`, {
    ...init,
    headers,
  });

  const text = await resp.text();
  let parsed: Record<string, unknown> = {};
  if (text) {
    try {
      parsed = JSON.parse(text) as Record<string, unknown>;
    } catch {
      parsed = { error: text };
    }
  }

  if (!resp.ok) {
    const message =
      typeof parsed.error === 'string' ? parsed.error : `Request failed (${resp.status})`;
    const code = typeof parsed.code === 'string' ? parsed.code : 'http_error';
    throw new ApiClientError(resp.status, code, message);
  }

  return parsed as unknown as T;
}

export const api = {
  health: () => request<HealthResponse>('/health'),
  doctor: () => request<DoctorReport>('/doctor'),

  agentsCatalog: (probe = false) =>
    request<{ agents: AgentCatalogEntry[] }>(`/agents/catalog?probe=${probe ? 'true' : 'false'}`),
  listAgentCooldowns: () => request<{ cooldowns: AgentCooldown[] }>('/agents/cooldowns'),
  clearAgentCooldown: (key: string) =>
    request<{ cleared: boolean; key: string; cooldowns: AgentCooldown[] }>(
      `/agents/cooldowns/${encodeURIComponent(key)}`,
      { method: 'DELETE' },
    ),
  clearAllAgentCooldowns: () =>
    request<{ cleared_count: number; cooldowns: AgentCooldown[] }>('/agents/cooldowns', {
      method: 'DELETE',
    }),
  previewCommand: (body: { spec: StageAgentSpec; worktree_path?: string; stage?: StageKind }) =>
    request<BuiltAgentCommand>('/agents/preview-command', {
      method: 'POST',
      body: JSON.stringify(body),
    }),

  listRepos: () => request<{ repositories: Repository[] }>('/repos'),
  createRepo: (body: CreateRepositoryPayload) =>
    request<Repository>('/repos', { method: 'POST', body: JSON.stringify(body) }),
  updateRepo: (id: string, body: UpdateRepositoryPayload) =>
    request<Repository>(`/repos/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(body),
    }),
  deleteRepo: (id: string) =>
    request<{ deleted: boolean }>(`/repos/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  previewRepoQuery: (body: { owner: string; name: string; query: string }) =>
    request<SearchIssuesResponse>('/repos/preview-query', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  pollRepo: (id: string) =>
    request<Record<string, unknown>>(`/repos/${encodeURIComponent(id)}/poll`, { method: 'POST' }),

  listWorkItems: (params?: {
    repo_id?: string;
    status?: string;
    search?: string;
    archived?: 'exclude' | 'only' | 'all';
  }) => {
    const qs = new URLSearchParams();
    if (params?.repo_id) qs.set('repo_id', params.repo_id);
    if (params?.status) qs.set('status', params.status);
    if (params?.search) qs.set('search', params.search);
    if (params?.archived) qs.set('archived', params.archived);
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return request<{
      work_items: WorkItem[];
      archived_count?: number;
      scheduler_paused: boolean;
    }>(`/work-items${suffix}`);
  },
  getWorkItem: (id: string) =>
    request<WorkItemDetail>(`/work-items/${encodeURIComponent(id)}`),
  createProblem: (body: {
    repo: string;
    title?: string;
    description: string;
    labels?: string[];
  }) =>
    request<WorkItem>('/work-items', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  triggerIssue: (body: {
    repo: string;
    issue_number: number;
    title?: string;
    body?: string;
    labels?: string[];
  }) =>
    request<WorkItem>('/work-items/trigger', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  uploadImage: (file: File) =>
    request<UploadedImage>('/uploads/images', {
      method: 'POST',
      headers: {
        'Content-Type': file.type || 'application/octet-stream',
        'X-Filename': encodeURIComponent(file.name || 'image.png'),
      },
      body: file,
    }),
  feishuStatus: () => request<FeishuStatus>('/imports/feishu/status'),
  listImports: () => request<{ imports: ImportSession[] }>('/imports'),
  createImport: (body: { url: string; repo: string; identity: SheetIdentity }) =>
    request<ImportDetail>('/imports', { method: 'POST', body: JSON.stringify(body) }),
  getImport: (id: string) => request<ImportDetail>(`/imports/${encodeURIComponent(id)}`),
  discardImport: (id: string) =>
    request<{ deleted: boolean }>(`/imports/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  previewSheet: (id: string, sheetId: string, headerRow: number, refresh = false) =>
    request<{ data: SheetData; suggested: ImportSheetConfig }>(
      `/imports/${encodeURIComponent(id)}/sheets/${encodeURIComponent(sheetId)}` +
        `?header_row=${headerRow}&refresh=${refresh}`,
    ),
  updateImport: (
    id: string,
    body: {
      configs?: ImportSheetConfig[];
      step?: ImportStep;
      start_mode?: ImportStartMode;
      identity?: SheetIdentity;
      enrich_spec?: StageAgentSpec;
      enrich_fallback_specs?: StageAgentSpec[];
    },
  ) =>
    request<ImportDetail>(`/imports/${encodeURIComponent(id)}/config`, {
      method: 'PUT',
      body: JSON.stringify(body),
    }),
  scanImport: (id: string) =>
    request<ImportDetail & { document_changed: boolean }>(
      `/imports/${encodeURIComponent(id)}/scan`,
      { method: 'POST' },
    ),
  updateImportRows: (id: string, body: UpdateImportRowsPayload) =>
    request<ImportDetail>(`/imports/${encodeURIComponent(id)}/rows`, {
      method: 'PATCH',
      body: JSON.stringify(body),
    }),
  retryImportImages: (id: string) =>
    request<ImportDetail>(`/imports/${encodeURIComponent(id)}/images/retry`, { method: 'POST' }),
  startImportEnrich: (id: string, rowIds?: string[]) =>
    request<ImportDetail>(`/imports/${encodeURIComponent(id)}/enrich`, {
      method: 'POST',
      body: JSON.stringify({ row_ids: rowIds }),
    }),
  cancelImportEnrich: (id: string) =>
    request<ImportDetail>(`/imports/${encodeURIComponent(id)}/enrich/cancel`, { method: 'POST' }),
  commitImport: (id: string) =>
    request<ImportDetail & { created_ids: string[]; failed: number }>(
      `/imports/${encodeURIComponent(id)}/commit`,
      { method: 'POST' },
    ),
  submitDecisions: (
    id: string,
    body: {
      decisions: Array<{
        blocker_id: string;
        selected_option_id?: string;
        custom_instruction?: string;
      }>;
      resume_target_override?: ResumeTarget;
    },
  ) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/decisions`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  waitExternalWorkItem: (id: string, body?: WaitExternalPayload) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/wait-external`, {
      method: 'POST',
      body: JSON.stringify(body ?? {}),
    }),
  completeHandover: (id: string) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/complete-handover`, {
      method: 'POST',
    }),
  pauseWorkItem: (id: string) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/pause`, { method: 'POST' }),
  resumeWorkItem: (id: string) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/resume`, { method: 'POST' }),
  cancelWorkItem: (id: string) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/cancel`, { method: 'POST' }),
  retryWorkItem: (id: string, body?: { start_stage?: StageKind; feedback?: string }) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/retry`, {
      method: 'POST',
      body: JSON.stringify(body ?? {}),
    }),
  pauseAll: () => request<BatchActionResult>('/work-items/pause-all', { method: 'POST' }),
  resumeAll: () => request<BatchActionResult>('/work-items/resume-all', { method: 'POST' }),
  cancelAll: () => request<BatchActionResult>('/work-items/cancel-all', { method: 'POST' }),
  deleteWorkItem: (id: string) =>
    request<{ deleted: boolean; id: string }>(`/work-items/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }),
  batchDeleteWorkItems: (ids: string[]) =>
    request<BatchDeleteResult>('/work-items/batch-delete', {
      method: 'POST',
      body: JSON.stringify({ ids }),
    }),
  archiveWorkItem: (id: string) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/archive`, {
      method: 'POST',
    }),
  unarchiveWorkItem: (id: string) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/unarchive`, {
      method: 'POST',
    }),
  batchArchiveWorkItems: (ids: string[]) =>
    request<BatchArchiveResult>('/work-items/batch-archive', {
      method: 'POST',
      body: JSON.stringify({ ids }),
    }),
  batchUnarchiveWorkItems: (ids: string[]) =>
    request<BatchUnarchiveResult>('/work-items/batch-unarchive', {
      method: 'POST',
      body: JSON.stringify({ ids }),
    }),
  deliverWorkItem: (
    id: string,
    body: {
      action:
        | 'push_draft_pr'
        | 'push_pr'
        | 'push_branch'
        | 'push_default_branch'
        | 'comment_only'
        | 'archive_local'
        | 'request_changes'
        | 'rebase_to_default'
        | 'merge_to_default';
      pr_title?: string;
      pr_body?: string;
      comment_body?: string;
      review_feedback?: string;
      push_default_branch?: boolean;
      squash_commits?: boolean;
    },
  ) =>
    request<WorkItem>(`/work-items/${encodeURIComponent(id)}/deliver`, {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  cleanupWorkItem: (id: string, force = false) =>
    request<WorkItemCleanupResult>(`/work-items/${encodeURIComponent(id)}/cleanup`, {
      method: 'POST',
      body: JSON.stringify({ force }),
    }),
  getDiff: (id: string) =>
    request<WorktreeDiff>(`/work-items/${encodeURIComponent(id)}/diff`),
  getCommits: (id: string) =>
    request<WorkItemCommits>(`/work-items/${encodeURIComponent(id)}/commits`),

  retrySheetStatus: (id: string) =>
    request<SheetStatus>(`/work-items/${encodeURIComponent(id)}/sheet-status/retry`, {
      method: 'POST',
    }),

  getRunLogs: (runId: string) =>
    request<RunLogsResponse>(`/runs/${encodeURIComponent(runId)}/logs`),
  openTerminal: (runId: string) =>
    request<{ opened: boolean; resume_command: string }>(
      `/runs/${encodeURIComponent(runId)}/open-terminal`,
      { method: 'POST' },
    ),

  getServerSettings: () => request<ServerSettings>('/settings/server'),
  putServerSettings: (body: {
    host: string;
    port: number;
    auth_token?: string | null;
    apply_immediately?: boolean;
  }) =>
    request<ServerSettings>('/settings/server', {
      method: 'PUT',
      body: JSON.stringify(body),
    }),
  getPipelineSettings: () => request<PipelineConfig>('/settings/pipeline'),
  putPipelineSettings: (cfg: PipelineConfig) =>
    request<PipelineConfig>('/settings/pipeline', {
      method: 'PUT',
      body: JSON.stringify(cfg),
    }),
  getPromptSettings: () => request<PromptTemplates>('/settings/prompts'),
  putPromptSettings: (templates: PromptTemplates) =>
    request<PromptTemplates>('/settings/prompts', {
      method: 'PUT',
      body: JSON.stringify(templates),
    }),
  resetPromptSettings: () => request<PromptTemplates>('/settings/prompts/reset', { method: 'POST' }),
  renderPromptPreview: (body: { stage: StageKind; templates?: PromptTemplates }) =>
    request<{ rendered: string }>('/settings/prompts/render-preview', {
      method: 'POST',
      body: JSON.stringify(body),
    }),
  getGeneralSettings: () => request<GeneralSettings>('/settings/general'),
  putGeneralSettings: (settings: GeneralSettings) =>
    request<GeneralSettings>('/settings/general', {
      method: 'PUT',
      body: JSON.stringify(settings),
    }),
  getNotificationSettings: () => request<NotificationSettings>('/settings/notifications'),
  putNotificationSettings: (settings: NotificationSettings) =>
    request<NotificationSettings>('/settings/notifications', {
      method: 'PUT',
      body: JSON.stringify(settings),
    }),
  listNotifications: (params?: {
    kind?: NotificationKind;
    unread_only?: boolean;
    limit?: number;
  }) => {
    const qs = new URLSearchParams();
    if (params?.kind) qs.set('kind', params.kind);
    if (params?.unread_only) qs.set('unread_only', 'true');
    if (params?.limit) qs.set('limit', String(params.limit));
    const suffix = qs.toString() ? `?${qs.toString()}` : '';
    return request<NotificationsListResponse>(`/notifications${suffix}`);
  },
  markNotificationRead: (id: string) =>
    request<{ notification: AppNotification; unread_count: number }>(
      `/notifications/${encodeURIComponent(id)}/read`,
      { method: 'POST' },
    ),
  markNotificationUnread: (id: string) =>
    request<{ notification: AppNotification; unread_count: number }>(
      `/notifications/${encodeURIComponent(id)}/unread`,
      { method: 'POST' },
    ),
  markAllNotificationsRead: (kind?: NotificationKind) =>
    request<{ updated_count: number; unread_count: number }>('/notifications/read-all', {
      method: 'POST',
      body: JSON.stringify(kind ? { kind } : {}),
    }),
  deleteNotification: (id: string) =>
    request<{ deleted: boolean; id: string; unread_count: number }>(
      `/notifications/${encodeURIComponent(id)}`,
      { method: 'DELETE' },
    ),
  clearNotifications: (readOnly = false) =>
    request<{ deleted_count: number; unread_count: number }>('/notifications/clear', {
      method: 'POST',
      body: JSON.stringify({ read_only: readOnly }),
    }),
  getSystemProxy: () => request<DetectedSystemProxy>('/settings/proxy/system'),
  getAutostart: () => request<ServiceStatus>('/service/autostart'),
  setAutostart: (enabled: boolean) =>
    request<ServiceStatus>('/service/autostart', {
      method: 'POST',
      body: JSON.stringify({ enabled }),
    }),
};
