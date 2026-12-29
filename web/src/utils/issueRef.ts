export interface IssueRef {
  number: number;
  /** `owner/name` when the text names a repository. */
  repo?: string;
}

function positiveIssueNumber(raw: string): number | null {
  const n = Number(raw);
  return Number.isSafeInteger(n) && n > 0 ? n : null;
}

/**
 * Recognizes text that is only an issue reference: `42`, `#42`, `# 42`, `issue 42`, `issue #42`,
 * `owner/repo#42`, or an issue URL. Anything with more content is a problem description and returns null.
 */
export function parseIssueRef(text: string): IssueRef | null {
  const t = text.trim();
  if (!t) return null;
  const url = t.match(/^https?:\/\/[^/\s]+\/([^/\s]+)\/([^/\s]+)\/issues\/(\d+)(?:[/?#]\S*)?$/i);
  if (url) {
    const number = positiveIssueNumber(url[3]);
    return number ? { repo: `${url[1]}/${url[2]}`, number } : null;
  }
  const short = t.match(/^([\w.-]+\/[\w.-]+)?#\s*(\d+)$/);
  if (short) {
    const number = positiveIssueNumber(short[2]);
    return number ? { repo: short[1], number } : null;
  }
  const prefixed = t.match(/^issue\s*#?\s*(\d+)$/i);
  if (prefixed) {
    const number = positiveIssueNumber(prefixed[1]);
    return number ? { number } : null;
  }
  if (/^\d+$/.test(t)) {
    const number = positiveIssueNumber(t);
    return number ? { number } : null;
  }
  return null;
}

/** Splits `owner/name` or a repository URL. Returns null until both parts are present. */
export function parseRepoSlug(text: string): { owner: string; name: string } | null {
  const t = text
    .trim()
    .replace(/^https?:\/\/[^/]+\//i, '')
    .replace(/^git@[^:]+:/i, '')
    .replace(/\.git\/?$/i, '')
    .replace(/\/+$/, '');
  const m = t.match(/^([^/\s]+)\/([^/\s]+)$/);
  return m ? { owner: m[1], name: m[2] } : null;
}
