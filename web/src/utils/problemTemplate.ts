// `derive_problem_title` in flowbench-core skips these headings; keep both lists in step.
const SECTIONS = ['问题描述', '复现步骤', '现状', '期望结果'];

const HEADING = `## (?:${SECTIONS.join('|')})[ \\t]*$`;

/** Initial content of the problem box: one heading per section, each with an empty line to fill in. */
export const PROBLEM_TEMPLATE = SECTIONS.map((name) => `## ${name}\n`).join('\n\n');

/** Caret position on the empty line below the first heading. */
export const PROBLEM_TEMPLATE_CARET = PROBLEM_TEMPLATE.indexOf('\n') + 1;

/** Drops template sections that were left empty. An untouched template becomes an empty string. */
export function stripEmptySections(text: string): string {
  const onlyHeading = new RegExp(`^${HEADING}`);
  return text
    .split(new RegExp(`^(?=${HEADING})`, 'm'))
    .filter((section) => !onlyHeading.test(section.trim()))
    .join('')
    .trim();
}

/** The text without template headings, to recognize an issue reference pasted into the template. */
export function stripTemplateHeadings(text: string): string {
  return text.replace(new RegExp(`^${HEADING}`, 'gm'), '').trim();
}
