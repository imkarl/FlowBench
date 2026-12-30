/** Used until the settings have loaded. */
export const DEFAULT_FIX_SUMMARY_LIMIT = 100;

/*
 * A code span without spaces, a run of Latin letters, digits and ASCII punctuation (a word or a
 * path), or any other single character, which covers Chinese text and its punctuation.
 */
const UNIT = /`[^`\s]+`|[\p{Script=Latin}\p{M}\p{N}\x21-\x5f\x61-\x7e]+|\S/gu;

/** Punctuation standing on its own is not a word. */
const ASCII_PUNCTUATION = /^[\x21-\x2f\x3a-\x40\x5b-\x60\x7b-\x7e]+$/;

/**
 * Cuts `text` after `limit` characters, where an English word or a path counts as one. Agents are
 * told the limit but do not count reliably, and older runs only have their unlimited summary.
 */
export function limitSummary(text: string, limit = DEFAULT_FIX_SUMMARY_LIMIT): string {
  const trimmed = text.trim();
  let count = 0;
  for (const match of trimmed.matchAll(UNIT)) {
    if (ASCII_PUNCTUATION.test(match[0])) continue;
    count += 1;
    if (count > limit) return `${trimmed.slice(0, match.index).trimEnd()}…`;
  }
  return trimmed;
}
