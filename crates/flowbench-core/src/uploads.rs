use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use ulid::Ulid;

/// Maximum allowed upload size for a single pasted/dropped image (20 MiB).
pub const MAX_IMAGE_UPLOAD_BYTES: usize = 20 * 1024 * 1024;

/// HTTP API prefix used to serve uploaded images back to the Web UI.
pub const UPLOAD_API_PREFIX: &str = "/api/v1/uploads/";

/// Worktree-relative directory where uploaded task images are staged for sandboxed agents.
pub const WORKTREE_ATTACHMENTS_REL_DIR: &str = ".flowbench/attachments";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedImageFormat {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl DetectedImageFormat {
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

/// Sniffs magic bytes to verify genuine raster image formats (PNG, JPEG, GIF, WebP).
/// Rejects SVG, HTML, and arbitrary binary payloads.
pub fn detect_image_format(bytes: &[u8]) -> Option<DetectedImageFormat> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(DetectedImageFormat::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(DetectedImageFormat::Jpeg);
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some(DetectedImageFormat::Gif);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(DetectedImageFormat::Webp);
    }
    None
}

/// Sanitizes an optional client filename for display (alt text) while stripping control chars
/// and path components.
pub fn sanitize_display_filename(original_name: Option<&str>, ext: &str) -> String {
    let raw = original_name
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .map(str::trim)
        .unwrap_or("");
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '[' | ']' | '<' | '>' | '\r' | '\n'))
        .take(120)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        format!("image.{ext}")
    } else {
        trimmed.to_string()
    }
}

/// Builds a collision-free, space-free, URL/Markdown-safe stored filename:
/// `<ULID>_<ascii_stem>.<ext>`.
pub fn build_stored_image_name(original_name: Option<&str>, ext: &str) -> String {
    let raw_leaf = original_name
        .and_then(|s| s.rsplit(['/', '\\']).next())
        .unwrap_or("");
    let stem = Path::new(raw_leaf)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");

    let mut safe_stem = String::new();
    let mut prev_dash = false;
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            safe_stem.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !safe_stem.is_empty() && !prev_dash {
            safe_stem.push('-');
            prev_dash = true;
        }
        if safe_stem.len() >= 40 {
            break;
        }
    }
    let safe_stem = safe_stem.trim_matches('-');
    let safe_stem = if safe_stem.is_empty() {
        "image"
    } else {
        safe_stem
    };

    format!("{}_{}.{}", Ulid::new(), safe_stem, ext)
}

/// Strictly validates a stored upload filename to prevent path traversal or unexpected file types.
pub fn is_valid_stored_image_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 160 {
        return false;
    }
    if name.contains("..") || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return false;
    }
    let Some(first) = name.chars().next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return false;
    }
    mime_type_for_image_name(name).is_some()
}

pub fn mime_type_for_image_name(name: &str) -> Option<&'static str> {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedAttachment {
    pub stored_name: String,
    pub source_path: PathBuf,
    pub worktree_rel_path: String,
    pub worktree_abs_path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedPromptAttachments {
    pub rewritten_body: String,
    pub attachments: Vec<StagedAttachment>,
}

/// Resolves a Markdown image destination to a verified stored upload inside `uploads_dir`.
/// Returns `None` for external URLs or any path outside `uploads_dir`.
fn resolve_uploaded_image(dest: &str, uploads_dir: &Path) -> Option<(String, PathBuf)> {
    let trimmed = dest.trim();
    if trimmed.is_empty() {
        return None;
    }

    let candidate_name = if let Some(rest) = trimmed.strip_prefix(UPLOAD_API_PREFIX) {
        let leaf = rest.split(['?', '#']).next().unwrap_or("");
        if is_valid_stored_image_name(leaf) {
            Some(leaf.to_string())
        } else {
            None
        }
    } else {
        let without_scheme = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        let path = Path::new(without_scheme);
        let leaf = path.file_name().and_then(|s| s.to_str())?;
        if !is_valid_stored_image_name(leaf) {
            return None;
        }
        let parent = path.parent()?;
        let same_dir = parent == uploads_dir
            || match (fs::canonicalize(parent), fs::canonicalize(uploads_dir)) {
                (Ok(a), Ok(b)) => a == b,
                _ => false,
            };
        if same_dir {
            Some(leaf.to_string())
        } else {
            None
        }
    }?;

    let expected = uploads_dir.join(&candidate_name);
    let canonical_uploads = fs::canonicalize(uploads_dir).ok()?;
    let canonical_file = fs::canonicalize(&expected).ok()?;
    if canonical_file.parent() != Some(canonical_uploads.as_path()) || !canonical_file.is_file() {
        return None;
    }

    Some((candidate_name, canonical_file))
}

#[derive(Debug)]
struct ParsedImageSpan {
    /// Byte range of the entire destination (including optional `<...>` and title) inside `(...)`.
    dest_start: usize,
    dest_end: usize,
    /// Extracted destination string without `<...>` wrapper or trailing title.
    dest: String,
    /// Byte offset immediately after the closing `)`.
    end: usize,
}

/// Attempts to parse a Markdown image `![alt](dest)` starting at `start` (which points to `!`).
fn parse_markdown_image_at(input: &str, start: usize) -> Option<ParsedImageSpan> {
    let bytes = input.as_bytes();
    if bytes.get(start) != Some(&b'!') || bytes.get(start + 1) != Some(&b'[') {
        return None;
    }

    // Scan alt text `[...]` (single-line; allow escaped `\]`).
    let mut i = start + 2;
    let mut found_bracket = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'\n' | b'\r' => return None,
            b']' => {
                found_bracket = true;
                i += 1;
                break;
            }
            _ => i += 1,
        }
    }
    if !found_bracket || bytes.get(i) != Some(&b'(') {
        return None;
    }
    i += 1; // skip '('

    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    let dest_start = i;

    let (dest, dest_end, mut cursor) = if bytes.get(i) == Some(&b'<') {
        let inner_start = i + 1;
        let mut j = inner_start;
        while j < bytes.len() {
            match bytes[j] {
                b'\n' | b'\r' | b'<' => return None,
                b'>' => break,
                _ => j += 1,
            }
        }
        if bytes.get(j) != Some(&b'>') {
            return None;
        }
        let dest_str = input[inner_start..j].to_string();
        (dest_str, j + 1, j + 1)
    } else {
        let mut j = i;
        let mut paren_depth = 0usize;
        while j < bytes.len() {
            match bytes[j] {
                b' ' | b'\t' | b'\n' | b'\r' => break,
                b'(' => {
                    paren_depth += 1;
                    j += 1;
                }
                b')' => {
                    if paren_depth == 0 {
                        break;
                    }
                    paren_depth -= 1;
                    j += 1;
                }
                _ => j += 1,
            }
        }
        let dest_str = input[i..j].to_string();
        (dest_str, j, j)
    };

    // Skip optional whitespace and title `"..."` or `'...'` until closing `)`.
    while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
        cursor += 1;
    }
    if matches!(bytes.get(cursor), Some(b'"' | b'\'')) {
        let quote = bytes[cursor];
        cursor += 1;
        while cursor < bytes.len() {
            if bytes[cursor] == b'\\' {
                cursor += 2;
                continue;
            }
            if bytes[cursor] == quote {
                cursor += 1;
                break;
            }
            if matches!(bytes[cursor], b'\n' | b'\r') {
                return None;
            }
            cursor += 1;
        }
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
    }

    if bytes.get(cursor) != Some(&b')') {
        return None;
    }

    Some(ParsedImageSpan {
        dest_start,
        dest_end,
        dest,
        end: cursor + 1,
    })
}

/// Scans `body` for Markdown images pointing at FlowBench uploads in `uploads_dir`,
/// copies them into `<worktree_path>/.flowbench/attachments/<stored_name>`, and returns
/// a prompt-ready copy of `body` with sandbox-safe worktree-relative image paths.
///
/// Never mutates the original `body` stored in SQLite and never touches files outside `uploads_dir`.
pub fn prepare_worktree_attachments(
    body: &str,
    uploads_dir: &Path,
    worktree_path: &Path,
) -> PreparedPromptAttachments {
    if body.is_empty() || !uploads_dir.exists() {
        return PreparedPromptAttachments {
            rewritten_body: body.to_string(),
            attachments: Vec::new(),
        };
    }

    let mut rewritten = String::with_capacity(body.len());
    let mut attachments: Vec<StagedAttachment> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut in_fence = false;
    let mut fence_char = b'`';
    let mut fence_len = 0usize;

    let mut offset = 0usize;
    for raw_line in body.split_inclusive('\n') {
        let trimmed_start = raw_line.trim_start_matches([' ', '\t']);
        let line_bytes = trimmed_start.as_bytes();

        if !in_fence {
            if line_bytes.starts_with(b"```") || line_bytes.starts_with(b"~~~") {
                fence_char = line_bytes[0];
                fence_len = line_bytes.iter().take_while(|&&b| b == fence_char).count();
                in_fence = true;
                rewritten.push_str(raw_line);
                offset += raw_line.len();
                continue;
            }
        } else {
            let closing_len = line_bytes.iter().take_while(|&&b| b == fence_char).count();
            if closing_len >= fence_len
                && trimmed_start[closing_len..]
                    .trim_matches([' ', '\t', '\r', '\n'])
                    .is_empty()
            {
                in_fence = false;
            }
            rewritten.push_str(raw_line);
            offset += raw_line.len();
            continue;
        }

        // Scan this non-fenced line for Markdown image syntax.
        let mut cursor = 0usize;
        while cursor < raw_line.len() {
            if let Some(rel_bang) = raw_line[cursor..].find("![") {
                let bang = cursor + rel_bang;
                if let Some(span) = parse_markdown_image_at(raw_line, bang) {
                    if let Some((stored_name, source_path)) =
                        resolve_uploaded_image(&span.dest, uploads_dir)
                    {
                        let rel_path = format!("{WORKTREE_ATTACHMENTS_REL_DIR}/{stored_name}");
                        let dst_dir = worktree_path.join(WORKTREE_ATTACHMENTS_REL_DIR);
                        let dst_path = dst_dir.join(&stored_name);

                        let staged_ok = if dst_path.is_file() {
                            true
                        } else {
                            fs::create_dir_all(&dst_dir)
                                .and_then(|_| fs::copy(&source_path, &dst_path).map(|_| ()))
                                .is_ok()
                        };

                        if staged_ok {
                            rewritten.push_str(&raw_line[cursor..span.dest_start]);
                            rewritten.push_str(&rel_path);
                            rewritten.push_str(&raw_line[span.dest_end..span.end]);

                            if seen.insert(stored_name.clone()) {
                                attachments.push(StagedAttachment {
                                    stored_name,
                                    source_path,
                                    worktree_rel_path: rel_path,
                                    worktree_abs_path: dst_path,
                                });
                            }
                            cursor = span.end;
                            continue;
                        }
                    }

                    rewritten.push_str(&raw_line[cursor..span.end]);
                    cursor = span.end;
                    continue;
                }

                rewritten.push_str(&raw_line[cursor..bang + 2]);
                cursor = bang + 2;
            } else {
                rewritten.push_str(&raw_line[cursor..]);
                break;
            }
        }

        let _ = offset;
        offset += raw_line.len();
    }

    PreparedPromptAttachments {
        rewritten_body: rewritten,
        attachments,
    }
}

/// Extracts the alt text of the first Markdown image on a line, and reports whether the line
/// consists exclusively of Markdown images and whitespace.
pub(crate) fn inspect_markdown_image_line(line: &str) -> (bool, Option<String>) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return (false, None);
    }

    let mut cursor = 0usize;
    let mut found_any = false;
    let mut first_alt: Option<String> = None;

    while cursor < trimmed.len() {
        let rest = &trimmed[cursor..];
        let ws = rest
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        cursor += ws;
        if cursor >= trimmed.len() {
            break;
        }
        let Some(span) = parse_markdown_image_at(trimmed, cursor) else {
            return (false, first_alt);
        };
        found_any = true;
        if first_alt.is_none() {
            // Alt text lies between `![` and the closing `]` right before `(`.
            if let Some(close_bracket) = trimmed[cursor + 2..span.dest_start].rfind(']') {
                let alt = trimmed[cursor + 2..cursor + 2 + close_bracket].trim();
                if !alt.is_empty() {
                    first_alt = Some(alt.to_string());
                }
            }
        }
        cursor = span.end;
    }

    (found_any, first_alt)
}
