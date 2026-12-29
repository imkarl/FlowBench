export interface DiffLine {
  kind: 'meta' | 'hunk' | 'add' | 'del' | 'context';
  text: string;
  /** Line number in the new file, or in the old file for removed lines. */
  number?: number;
}

export interface DiffFile {
  path: string;
  lines: DiffLine[];
}

/** Splits unified diff text into files with real line numbers. */
export function parseDiff(diffText: string): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | null = null;
  let inHunk = false;
  let oldNo = 0;
  let newNo = 0;

  const rows = diffText.split('\n');
  if (rows.at(-1) === '') rows.pop();

  for (const row of rows) {
    if (row.startsWith('diff --git ')) {
      const path = row.match(/ b\/(.+)$/)?.[1] ?? row.slice('diff --git '.length);
      file = { path, lines: [] };
      files.push(file);
      inHunk = false;
      continue;
    }
    if (!file) {
      file = { path: '', lines: [] };
      files.push(file);
    }
    const hunk = row.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
    if (hunk) {
      inHunk = true;
      oldNo = Number(hunk[1]);
      newNo = Number(hunk[2]);
      file.lines.push({ kind: 'hunk', text: row });
    } else if (!inHunk) {
      // The file header already shows the path; keep only what it does not say (renames, modes…).
      if (!/^(index |--- |\+\+\+ )/.test(row)) file.lines.push({ kind: 'meta', text: row });
    } else if (row.startsWith('+')) {
      file.lines.push({ kind: 'add', text: row, number: newNo++ });
    } else if (row.startsWith('-')) {
      file.lines.push({ kind: 'del', text: row, number: oldNo++ });
    } else if (row.startsWith('\\')) {
      file.lines.push({ kind: 'meta', text: row });
    } else {
      file.lines.push({ kind: 'context', text: row, number: newNo++ });
      oldNo += 1;
    }
  }
  return files;
}
