export interface CommitConventionPreset {
  label: string;
  content: string;
}

export const COMMIT_CONVENTION_PRESETS: CommitConventionPreset[] = [
  {
    label: 'Conventional Commits + 关联 Issue',
    content:
      '使用单行 Conventional Commits 格式（<type>(<scope>): <subject>），清晰描述具体代码改动，并在主题末尾关联当前 Issue 编号，如 fix(auth): prevent token refresh race (#42)。',
  },
  {
    label: '中文单行提交 + 关联 Issue',
    content:
      '使用中文单行提交，格式为 <type>(<scope>): <中文变更摘要> (#<issue>)，例如 fix(登录): 修复并发刷新令牌失效问题 (#42)；仅描述具体改动，不写冗长正文。',
  },
  {
    label: '英文单行（无 Issue 后缀）',
    content:
      'Always use a concise single-line Conventional Commit subject in English (<type>(<scope>): <subject>). Do not include multi-line body or issue references.',
  },
];

export const COMMIT_CONVENTIONS_PRIORITY_HINT =
  '优先级：仓库独立配置 > 仓库内规范文件（AGENTS.md / CONTRIBUTING.md / commitlint 等） > 全局默认配置 > 内置 Conventional Commits + 关联 Issue 编号';
