import { getStoredAuthToken } from '../api';

export const MAX_IMAGE_UPLOAD_BYTES = 20 * 1024 * 1024;

const SUPPORTED_IMAGE_MIME_TYPES = new Set([
  'image/png',
  'image/jpeg',
  'image/gif',
  'image/webp',
]);

const SUPPORTED_IMAGE_EXT_RE = /\.(?:png|jpe?g|gif|webp)$/i;
const LOCAL_UPLOAD_PATH_RE =
  /(?:^|[\\/])uploads[\\/]([A-Za-z0-9][A-Za-z0-9._-]*\.(?:png|jpe?g|gif|webp))$/i;

export interface ExtractedMarkdownImage {
  /** Stable key for list rendering (index + span). */
  key: string;
  alt: string;
  src: string;
  raw: string;
  start: number;
  end: number;
}

export function isSupportedImageFile(file: File): boolean {
  if (file.type && SUPPORTED_IMAGE_MIME_TYPES.has(file.type.toLowerCase())) {
    return true;
  }
  return !file.type && SUPPORTED_IMAGE_EXT_RE.test(file.name);
}

/** Collects supported raster image files from a clipboard or drag-and-drop DataTransfer. */
export function extractImageFiles(dt: DataTransfer | null | undefined): File[] {
  if (!dt) return [];
  const files: File[] = [];

  if (dt.items && dt.items.length > 0) {
    for (const item of Array.from(dt.items)) {
      if (item.kind !== 'file') continue;
      const file = item.getAsFile();
      if (file && isSupportedImageFile(file)) {
        files.push(file);
      }
    }
    if (files.length > 0) return files;
  }

  if (dt.files && dt.files.length > 0) {
    for (const file of Array.from(dt.files)) {
      if (isSupportedImageFile(file)) {
        files.push(file);
      }
    }
  }
  return files;
}

export function sanitizeImageAlt(name: string): string {
  const cleaned = name
    .replace(/[\r\n[\]<>]/g, '')
    .trim()
    .slice(0, 120);
  return cleaned || 'image';
}

/**
 * Formats an Agent- and CommonMark-compatible Markdown image tag.
 * Wraps the destination in `<...>` when the local path contains spaces or parentheses
 * (for example macOS `~/Library/Application Support/FlowBench/uploads/...`).
 */
export function formatMarkdownImage(alt: string, path: string): string {
  const safeAlt = sanitizeImageAlt(alt);
  const needsBrackets = /[\s()<>]/.test(path);
  return needsBrackets ? `![${safeAlt}](<${path}>)` : `![${safeAlt}](${path})`;
}

function appendAuthTokenIfUploadApi(url: string): string {
  if (!url.startsWith('/api/v1/uploads/')) return url;
  const token = getStoredAuthToken();
  if (!token) return url;
  if (/[?&]token=/.test(url)) return url;
  const sep = url.includes('?') ? '&' : '?';
  return `${url}${sep}token=${encodeURIComponent(token)}`;
}

/**
 * Maps local FlowBench upload paths (such as `/Users/.../FlowBench/uploads/01JK_shot.png`)
 * to their servable `/api/v1/uploads/...` preview URL so images render directly in the browser
 * while the Markdown keeps the real local path for Agents.
 */
export function resolveUploadedImageUrl(
  src: string,
  knownUrlByPath?: ReadonlyMap<string, string>,
): string {
  const trimmed = src.trim();
  if (!trimmed) return '';
  const unwrapped =
    trimmed.startsWith('<') && trimmed.endsWith('>') ? trimmed.slice(1, -1).trim() : trimmed;

  const direct = knownUrlByPath?.get(unwrapped);
  if (direct) return appendAuthTokenIfUploadApi(direct);

  if (unwrapped.startsWith('/api/v1/uploads/')) {
    return appendAuthTokenIfUploadApi(unwrapped);
  }

  let decoded = unwrapped;
  try {
    decoded = decodeURIComponent(unwrapped);
  } catch {
    // Keep raw string when percent sequences aren't valid UTF-8.
  }

  const fromDecoded = knownUrlByPath?.get(decoded);
  if (fromDecoded) return appendAuthTokenIfUploadApi(fromDecoded);

  const isLocalPath =
    decoded.startsWith('/') ||
    decoded.startsWith('file://') ||
    /^[A-Za-z]:[\\/]/.test(decoded);
  if (isLocalPath) {
    const withoutScheme = decoded.replace(/^file:\/\//i, '');
    const m = withoutScheme.match(LOCAL_UPLOAD_PATH_RE);
    if (m) {
      return appendAuthTokenIfUploadApi(`/api/v1/uploads/${m[1]}`);
    }
  }

  return unwrapped;
}

interface ParsedImageOnLine {
  alt: string;
  src: string;
  end: number;
}

function parseMarkdownImageAt(line: string, start: number): ParsedImageOnLine | null {
  if (line[start] !== '!' || line[start + 1] !== '[') return null;

  let i = start + 2;
  let altEnd = -1;
  while (i < line.length) {
    const ch = line[i];
    if (ch === '\\') {
      i += 2;
      continue;
    }
    if (ch === '\n' || ch === '\r') return null;
    if (ch === ']') {
      altEnd = i;
      i += 1;
      break;
    }
    i += 1;
  }
  if (altEnd === -1 || line[i] !== '(') return null;
  const alt = line.slice(start + 2, altEnd);
  i += 1;

  while (i < line.length && (line[i] === ' ' || line[i] === '\t')) i += 1;

  let src = '';
  if (line[i] === '<') {
    const innerStart = i + 1;
    let j = innerStart;
    while (j < line.length) {
      const ch = line[j];
      if (ch === '\n' || ch === '\r' || ch === '<') return null;
      if (ch === '>') break;
      j += 1;
    }
    if (line[j] !== '>') return null;
    src = line.slice(innerStart, j);
    i = j + 1;
  } else {
    const innerStart = i;
    let j = i;
    let depth = 0;
    while (j < line.length) {
      const ch = line[j];
      if (ch === ' ' || ch === '\t' || ch === '\n' || ch === '\r') break;
      if (ch === '(') {
        depth += 1;
      } else if (ch === ')') {
        if (depth === 0) break;
        depth -= 1;
      }
      j += 1;
    }
    src = line.slice(innerStart, j);
    i = j;
  }

  while (i < line.length && (line[i] === ' ' || line[i] === '\t')) i += 1;
  if (line[i] === '"' || line[i] === "'") {
    const quote = line[i];
    i += 1;
    while (i < line.length) {
      if (line[i] === '\\') {
        i += 2;
        continue;
      }
      if (line[i] === quote) {
        i += 1;
        break;
      }
      if (line[i] === '\n' || line[i] === '\r') return null;
      i += 1;
    }
    while (i < line.length && (line[i] === ' ' || line[i] === '\t')) i += 1;
  }

  if (line[i] !== ')') return null;
  return { alt, src, end: i + 1 };
}

/**
 * Extracts Markdown images (`![alt](path)` and `![alt](<path>)`) outside fenced code blocks,
 * preserving exact character offsets for editing and removal.
 */
export function extractMarkdownImages(text: string): ExtractedMarkdownImage[] {
  if (!text) return [];
  const results: ExtractedMarkdownImage[] = [];

  let inFence = false;
  let fenceChar = '';
  let fenceLen = 0;
  let offset = 0;

  const lines = text.match(/[^\n]*\n|[^\n]+$/g) ?? [];
  for (const rawLine of lines) {
    const trimmed = rawLine.replace(/^[ \t]+/, '');
    if (!inFence) {
      const open = trimmed.match(/^(`{3,}|~{3,})/);
      if (open) {
        inFence = true;
        fenceChar = open[1][0];
        fenceLen = open[1].length;
        offset += rawLine.length;
        continue;
      }
    } else {
      const closeRe = new RegExp(`^${fenceChar}{${fenceLen},}[ \\t\\r\\n]*$`);
      if (closeRe.test(trimmed)) {
        inFence = false;
      }
      offset += rawLine.length;
      continue;
    }

    let cursor = 0;
    while (cursor < rawLine.length) {
      const bang = rawLine.indexOf('![', cursor);
      if (bang === -1) break;
      const parsed = parseMarkdownImageAt(rawLine, bang);
      if (parsed) {
        const start = offset + bang;
        const end = offset + parsed.end;
        results.push({
          key: `${start}-${end}-${parsed.src || parsed.alt}`,
          alt: parsed.alt,
          src: parsed.src,
          raw: rawLine.slice(bang, parsed.end),
          start,
          end,
        });
        cursor = parsed.end;
      } else {
        cursor = bang + 2;
      }
    }
    offset += rawLine.length;
  }

  return results;
}

/** Removes a Markdown image span and cleans up stray surrounding blank lines. */
export function removeMarkdownImage(
  text: string,
  span: Pick<ExtractedMarkdownImage, 'start' | 'end'>,
): string {
  const before = text.slice(0, span.start);
  const after = text.slice(span.end);
  const lineStartOnly = before.length === 0 || before.endsWith('\n');
  const lineEndOnly = after.length === 0 || after.startsWith('\n');

  if (lineStartOnly && lineEndOnly) {
    if (after.startsWith('\n')) {
      return `${before}${after.slice(1)}`.replace(/\n{3,}/g, '\n\n');
    }
    if (before.endsWith('\n')) {
      return `${before.slice(0, -1)}${after}`.replace(/\n{3,}/g, '\n\n');
    }
  }
  return `${before}${after}`;
}

/** Inserts an image Markdown block cleanly at `[start, end]`, separating adjacent text onto its own line. */
export function insertImageBlock(
  text: string,
  start: number,
  end: number,
  block: string,
): { next: string; caret: number } {
  const before = text.slice(0, start);
  const after = text.slice(end);
  const prefix = before.length > 0 && !before.endsWith('\n') ? '\n' : '';
  const suffix = after.length > 0 && !after.startsWith('\n') ? '\n' : '';
  const inserted = `${prefix}${block}${suffix}`;
  return {
    next: `${before}${inserted}${after}`,
    caret: before.length + inserted.length,
  };
}
