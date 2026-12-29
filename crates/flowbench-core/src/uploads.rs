use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// Maximum allowed upload size for a single pasted/dropped image (20 MiB).
pub const MAX_IMAGE_UPLOAD_BYTES: usize = 20 * 1024 * 1024;

/// HTTP API prefix used to serve uploaded images back to the Web UI.
pub const UPLOAD_API_PREFIX: &str = "/api/v1/uploads/";

/// Worktree-relative directory where uploaded task images are staged for sandboxed agents.
pub const WORKTREE_ATTACHMENTS_REL_DIR: &str = ".flowbench/attachments";

/// Default minimum age an unreferenced file in `uploads/` must reach before scheduled
/// orphan image GC removes it, protecting images pasted in an open task editor draft.
pub const DEFAULT_ORPHAN_UPLOAD_GRACE_PERIOD: Duration = Duration::from_secs(60 * 60);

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredUpload {
    pub filename: String,
    pub stored_name: String,
    pub path: PathBuf,
    pub mime_type: &'static str,
}

impl StoredUpload {
    pub fn url(&self) -> String {
        format!("{UPLOAD_API_PREFIX}{}", self.stored_name)
    }
}

#[derive(Debug)]
pub enum StoreUploadError {
    /// The content is not an acceptable image.
    Rejected(String),
    Io(std::io::Error),
}

/// Validates image bytes and stores them under a fresh name in `uploads_dir`.
pub fn store_uploaded_image(
    uploads_dir: &Path,
    bytes: &[u8],
    original_name: Option<&str>,
) -> Result<StoredUpload, StoreUploadError> {
    let reject = |msg: String| Err(StoreUploadError::Rejected(msg));
    if bytes.is_empty() {
        return reject("上传图片内容不能为空".to_string());
    }
    if bytes.len() > MAX_IMAGE_UPLOAD_BYTES {
        return reject(format!(
            "图片大小不能超过 {} MB",
            MAX_IMAGE_UPLOAD_BYTES / (1024 * 1024)
        ));
    }
    let Some(format) = detect_image_format(bytes) else {
        return reject("不支持的图片格式，仅支持 PNG、JPEG、GIF 或 WebP 图片".to_string());
    };
    let filename = sanitize_display_filename(original_name, format.extension());
    let stored_name = build_stored_image_name(Some(&filename), format.extension());
    fs::create_dir_all(uploads_dir).map_err(StoreUploadError::Io)?;
    let stored_path = uploads_dir.join(&stored_name);
    fs::write(&stored_path, bytes).map_err(StoreUploadError::Io)?;
    Ok(StoredUpload {
        filename,
        stored_name,
        path: fs::canonicalize(&stored_path).unwrap_or(stored_path),
        mime_type: format.mime_type(),
    })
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

/// Summary of an uploaded-image reclamation or scheduled orphan GC pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadGcReport {
    pub scanned_files: usize,
    pub referenced_files: usize,
    pub deleted_files: Vec<String>,
    pub skipped_recent_files: usize,
    pub skipped_non_upload_entries: usize,
    pub reclaimed_bytes: u64,
    pub errors: Vec<String>,
}

fn percent_decode_path(raw: &str) -> Option<String> {
    if !raw.contains('%') {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(val) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

fn path_matches_uploads_dir(
    candidate_path: &Path,
    uploads_dir: &Path,
    canonical_uploads: Option<&Path>,
) -> Option<String> {
    let leaf = candidate_path.file_name().and_then(|s| s.to_str())?;
    if !is_valid_stored_image_name(leaf) {
        return None;
    }
    let parent = candidate_path.parent()?;
    let same_dir = parent == uploads_dir
        || canonical_uploads.is_some_and(|cu| parent == cu)
        || match (fs::canonicalize(parent).ok(), canonical_uploads) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    if same_dir {
        Some(leaf.to_string())
    } else {
        None
    }
}

/// Resolves a Markdown destination to a validated FlowBench upload filename inside `uploads_dir`,
/// without requiring the file to currently exist on disk.
fn resolve_uploaded_image_name(
    dest: &str,
    uploads_dir: &Path,
    canonical_uploads: Option<&Path>,
) -> Option<String> {
    let trimmed = dest.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix(UPLOAD_API_PREFIX) {
        let leaf = rest.split(['?', '#']).next().unwrap_or("");
        return is_valid_stored_image_name(leaf).then(|| leaf.to_string());
    }

    let without_scheme = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    if let Some(name) =
        path_matches_uploads_dir(Path::new(without_scheme), uploads_dir, canonical_uploads)
    {
        return Some(name);
    }

    if let Some(decoded) = percent_decode_path(without_scheme) {
        return path_matches_uploads_dir(Path::new(&decoded), uploads_dir, canonical_uploads);
    }

    None
}

/// Resolves a Markdown image destination to a verified stored upload inside `uploads_dir`.
/// Returns `None` for external URLs or any path outside `uploads_dir`.
fn resolve_uploaded_image(dest: &str, uploads_dir: &Path) -> Option<(String, PathBuf)> {
    let canonical_uploads = fs::canonicalize(uploads_dir).ok()?;
    let candidate_name =
        resolve_uploaded_image_name(dest, uploads_dir, Some(canonical_uploads.as_path()))?;

    let expected = uploads_dir.join(&candidate_name);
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
    parse_markdown_bracket_destination(input, start + 1)
}

/// Attempts to parse a Markdown `[label](dest)` destination starting at `bracket_start` (`[`).
fn parse_markdown_bracket_destination(input: &str, bracket_start: usize) -> Option<ParsedImageSpan> {
    let bytes = input.as_bytes();
    if bytes.get(bracket_start) != Some(&b'[') {
        return None;
    }

    // Scan alt/label text `[...]` (single-line; allow escaped `\]`).
    let mut i = bracket_start + 1;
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

fn scan_prefix_upload_tokens(text: &str, prefix: &str, out: &mut HashSet<String>) {
    if prefix.is_empty() {
        return;
    }
    let mut search_from = 0usize;
    while let Some(rel_idx) = text[search_from..].find(prefix) {
        let start = search_from + rel_idx + prefix.len();
        let rest = &text[start..];
        let token_len = rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            .count();
        let next_byte = rest.as_bytes().get(token_len).copied();
        let followed_by_path_sep = matches!(next_byte, Some(b'/' | b'\\'));
        if token_len > 0 && !followed_by_path_sep {
            let candidate = &rest[..token_len];
            if is_valid_stored_image_name(candidate) {
                out.insert(candidate.to_string());
            }
        }
        search_from = start;
    }
}

/// Scans `body` for all validated FlowBench upload filenames referenced inside `uploads_dir`,
/// covering Markdown images/links (`![alt](dest)`, `[text](dest)`), raw `/api/v1/uploads/<name>`
/// URLs, and raw `<uploads_dir>/<name>` paths (including `file://` and percent-encoded paths).
///
/// Conservatively scans fenced code blocks as well so GC never reclaims a referenced filename.
pub fn extract_referenced_upload_names_with_canonical(
    body: &str,
    uploads_dir: &Path,
    canonical_uploads: Option<&Path>,
) -> HashSet<String> {
    let mut referenced = HashSet::new();
    if body.is_empty() {
        return referenced;
    }

    // 1. Parse Markdown images `![...](dest)` and links `[...](dest)` line-by-line.
    for raw_line in body.split_inclusive('\n') {
        let mut cursor = 0usize;
        while cursor < raw_line.len() {
            let Some(rel_bracket) = raw_line[cursor..].find('[') else {
                break;
            };
            let bracket = cursor + rel_bracket;
            if let Some(span) = parse_markdown_bracket_destination(raw_line, bracket) {
                if let Some(name) =
                    resolve_uploaded_image_name(&span.dest, uploads_dir, canonical_uploads)
                {
                    referenced.insert(name);
                }
                cursor = span.end;
            } else {
                cursor = bracket + 1;
            }
        }
    }

    // 2. Also capture raw `/api/v1/uploads/<name>` and `<uploads_dir>/<name>` references
    //    (e.g. HTML `<img>` tags or bare paths/URLs pasted directly in text).
    scan_prefix_upload_tokens(body, UPLOAD_API_PREFIX, &mut referenced);

    let mut dir_prefixes: Vec<String> = Vec::with_capacity(4);
    let mut push_dir_prefix = |dir: &Path| {
        let s = dir.to_string_lossy();
        let trimmed = s.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return;
        }
        let with_slash = format!("{trimmed}/");
        if !dir_prefixes.contains(&with_slash) {
            dir_prefixes.push(with_slash);
        }
        #[cfg(windows)]
        {
            let with_backslash = format!("{trimmed}\\");
            if !dir_prefixes.contains(&with_backslash) {
                dir_prefixes.push(with_backslash);
            }
        }
    };
    push_dir_prefix(uploads_dir);
    if let Some(cu) = canonical_uploads {
        push_dir_prefix(cu);
    }
    for prefix in &dir_prefixes {
        scan_prefix_upload_tokens(body, prefix, &mut referenced);
    }

    referenced
}

/// Convenience wrapper around [`extract_referenced_upload_names_with_canonical`] that resolves
/// the canonical path of `uploads_dir` once per call.
pub fn extract_referenced_upload_names(body: &str, uploads_dir: &Path) -> HashSet<String> {
    let canonical_uploads = fs::canonicalize(uploads_dir).ok();
    extract_referenced_upload_names_with_canonical(
        body,
        uploads_dir,
        canonical_uploads.as_deref(),
    )
}

/// Determines the age of a stored upload file for orphan-GC grace-period checks.
/// Uses filesystem modification time first, falling back to creation time or the ULID
/// timestamp embedded in `<ULID>_<stem>.<ext>`. Returns `Duration::ZERO` on future clock skew.
pub fn upload_file_age(path: &Path, stored_name: &str, now: SystemTime) -> Option<Duration> {
    let meta = fs::symlink_metadata(path).ok()?;
    if let Ok(mtime) = meta.modified() {
        return Some(now.duration_since(mtime).unwrap_or(Duration::ZERO));
    }
    if let Ok(ctime) = meta.created() {
        return Some(now.duration_since(ctime).unwrap_or(Duration::ZERO));
    }
    let ulid_part = stored_name.split('_').next()?;
    let ulid = Ulid::from_string(ulid_part).ok()?;
    let created_ms = ulid.timestamp_ms();
    let created_time = UNIX_EPOCH + Duration::from_millis(created_ms);
    Some(now.duration_since(created_time).unwrap_or(Duration::ZERO))
}

/// Safely removes a single stored upload file inside `uploads_dir`.
///
/// Safety invariants:
/// - Rejects any filename failing [`is_valid_stored_image_name`].
/// - Refuses to remove directories or symlinks (never follows a symlink outside `uploads_dir`).
/// - Verifies the canonical file parent matches `canonical_uploads`.
/// - Treats `NotFound` as a no-op (`Ok(None)`).
///
/// Returns `Ok(Some(bytes_reclaimed))` when a file was deleted, or `Ok(None)` when skipped/missing.
pub fn remove_uploaded_image_if_safe(
    uploads_dir: &Path,
    canonical_uploads: Option<&Path>,
    stored_name: &str,
) -> std::io::Result<Option<u64>> {
    if !is_valid_stored_image_name(stored_name) {
        return Ok(None);
    }
    let candidate = uploads_dir.join(stored_name);
    let meta = match fs::symlink_metadata(&candidate) {
        Ok(m) => m,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !meta.file_type().is_file() {
        return Ok(None);
    }
    let Some(canonical_root) = canonical_uploads else {
        return Ok(None);
    };
    let canonical_file = match fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if canonical_file.parent() != Some(canonical_root) {
        return Ok(None);
    }
    let bytes = meta.len();
    match fs::remove_file(&candidate) {
        Ok(()) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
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
