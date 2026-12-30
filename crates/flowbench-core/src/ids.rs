use ulid::Ulid;

use crate::models::SOURCE_KIND_PROBLEM;
use crate::uploads::inspect_markdown_image_line;

pub fn new_id() -> String {
    Ulid::new().to_string()
}

pub fn make_work_item_id(repo_id: &str, external_number: i64) -> String {
    format!("{repo_id}#{external_number}")
}

pub fn make_problem_work_item_id(repo_id: &str, sequence_number: i64) -> String {
    format!("{repo_id}#problem-{sequence_number}")
}

/// Generates a branch-safe slug from an issue or problem title.
pub fn slugify(input: &str, max_len: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= max_len {
            break;
        }
    }

    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "task".to_string()
    } else {
        trimmed
    }
}

pub fn make_branch_name(issue_number: i64, title: &str) -> String {
    let slug = slugify(title, 40);
    format!("flowbench/issue-{issue_number}-{slug}")
}

pub fn make_branch_name_for_source(source_kind: &str, number: i64, title: &str) -> String {
    if source_kind == SOURCE_KIND_PROBLEM {
        let slug = slugify(title, 40);
        format!("flowbench/problem-{number}-{slug}")
    } else {
        make_branch_name(number, title)
    }
}

pub fn make_worktree_dir_name(source_kind: &str, number: i64) -> String {
    if source_kind == SOURCE_KIND_PROBLEM {
        format!("problem-{number}")
    } else {
        format!("issue-{number}")
    }
}

/// Section headings of the problem template (`web/src/utils/problemTemplate.ts`) and of imported
/// tasks. They name a section, not the problem, so they never become a title.
const SECTION_HEADINGS: [&str; 5] = ["问题描述", "复现步骤", "现状", "期望结果", "期望表现"];

/// Derives a concise single-line title from a free-form problem description.
/// Skips lines consisting solely of Markdown images so pasted screenshots on the first line
/// don't become raw image paths in the task title, and skips the template's section headings.
pub fn derive_problem_title(description: &str) -> String {
    let mut fallback_image_alt: Option<String> = None;
    let mut saw_image_line = false;
    let mut first_line = "";

    for raw in description.lines() {
        let cleaned = raw
            .trim()
            .trim_start_matches(['#', '-', '*', '>', ' ', '\t'])
            .trim();
        if cleaned.is_empty()
            || (raw.trim_start().starts_with('#') && SECTION_HEADINGS.contains(&cleaned))
        {
            continue;
        }
        let (is_pure_image, alt) = inspect_markdown_image_line(cleaned);
        if is_pure_image {
            saw_image_line = true;
            if fallback_image_alt.is_none() {
                fallback_image_alt = alt;
            }
            continue;
        }
        first_line = cleaned;
        break;
    }

    let collapsed = first_line
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let candidate = if !collapsed.is_empty() {
        collapsed
    } else if let Some(alt) = fallback_image_alt {
        alt
    } else if saw_image_line {
        "图片问题".to_string()
    } else {
        return "未命名问题".to_string();
    };

    const MAX_CHARS: usize = 80;
    let char_count = candidate.chars().count();
    if char_count <= MAX_CHARS {
        candidate
    } else {
        let truncated: String = candidate.chars().take(MAX_CHARS - 1).collect();
        format!("{truncated}…")
    }
}
