use flowbench_core::DEFAULT_ISSUE_FILTER_QUERY;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use thiserror::Error;

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Error)]
pub enum QueryError {
    #[error("query references '@me' but current GitHub login could not be resolved")]
    MissingCurrentLogin,
}

/// Returns `true` if `raw_query` (falling back to `DEFAULT_ISSUE_FILTER_QUERY` when blank)
/// references `@me` outside quoted literals and therefore needs the authenticated GitHub login.
pub fn query_needs_current_login(raw_query: &str) -> bool {
    let base = effective_base_query(raw_query);
    scan_at_me(base, None).0
}

/// Normalizes a repository's GitHub Search Query per Section 9.1:
/// 1. Prepends `repo:<owner>/<name>` if no positive `repo:` qualifier is present.
/// 2. Expands `@me` occurrences (`assignee:@me`, `author:@me`, `mentions:@me`, etc.)
///    to the authenticated login so PAT and OAuth tokens behave identically.
/// 3. Ensures `is:issue` is guaranteed across all branches when not already enforced
///    by `is:issue` or `type:issue`.
/// 4. Wraps top-level `OR` queries in parentheses whenever `repo:` or `is:issue` is
///    prepended so those qualifiers apply to every `OR` branch under GitHub Advanced Search.
pub fn normalize_issue_filter_query(
    raw_query: &str,
    owner: &str,
    name: &str,
    current_login: Option<&str>,
) -> Result<String, QueryError> {
    let base = effective_base_query(raw_query);

    let expanded = if scan_at_me(base, None).0 {
        let login = current_login
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(QueryError::MissingCurrentLogin)?;
        scan_at_me(base, Some(login)).1
    } else {
        base.to_string()
    };

    let has_repo = expr_has_repo_qualifier(&expanded);
    let has_issue_qualifier = expr_guarantees_issue_qualifier(&expanded);
    let has_top_level_or = split_top_level_or(&expanded).len() > 1;

    let mut prefixes = Vec::new();
    if !has_repo {
        prefixes.push(format!("repo:{owner}/{name}"));
    }
    if !has_issue_qualifier {
        prefixes.push("is:issue".to_string());
    }

    if prefixes.is_empty() {
        return Ok(expanded);
    }

    let body = if has_top_level_or {
        format!("({expanded})")
    } else {
        expanded
    };
    prefixes.push(body);

    Ok(prefixes.join(" "))
}

fn effective_base_query(raw_query: &str) -> &str {
    let trimmed = raw_query.trim();
    if trimmed.is_empty() {
        DEFAULT_ISSUE_FILTER_QUERY
    } else {
        trimmed
    }
}

fn is_escaped_quote(bytes: &[u8], quote_idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut j = quote_idx;
    while j > 0 && bytes[j - 1] == b'\\' {
        backslashes += 1;
        j -= 1;
    }
    backslashes % 2 == 1
}

fn is_at_me_at(s: &str, idx: usize) -> bool {
    let bytes = s.as_bytes();
    if idx + 3 > bytes.len() || !bytes[idx..idx + 3].eq_ignore_ascii_case(b"@me") {
        return false;
    }
    let prev_ok = s[..idx]
        .chars()
        .next_back()
        .is_none_or(|c| c.is_whitespace() || c == ':' || c == '(');
    let next_ok = s[idx + 3..]
        .chars()
        .next()
        .is_none_or(|c| c.is_whitespace() || c == ')');
    prev_ok && next_ok
}

fn scan_at_me(s: &str, replacement: Option<&str>) -> (bool, String) {
    let bytes = s.as_bytes();
    let mut out = if replacement.is_some() {
        String::with_capacity(s.len())
    } else {
        String::new()
    };
    let mut found = false;
    let mut in_quotes = false;
    let mut i = 0;

    while i < s.len() {
        let ch = s[i..].chars().next().expect("valid utf-8 boundary");
        if ch == '"' && !is_escaped_quote(bytes, i) {
            in_quotes = !in_quotes;
            if replacement.is_some() {
                out.push(ch);
            }
            i += 1;
            continue;
        }
        if !in_quotes && ch == '@' && is_at_me_at(s, i) {
            found = true;
            if let Some(login) = replacement {
                out.push_str(login);
                i += 3;
                continue;
            }
            return (true, out);
        }
        if replacement.is_some() {
            out.push(ch);
        }
        i += ch.len_utf8();
    }

    (found, out)
}

fn split_top_level_or(expr: &str) -> Vec<&str> {
    let bytes = expr.as_bytes();
    let mut branches = Vec::new();
    let mut in_quotes = false;
    let mut depth: usize = 0;
    let mut seg_start = 0;
    let mut i = 0;

    while i < expr.len() {
        let ch = expr[i..].chars().next().expect("valid utf-8 boundary");
        if ch == '"' && !is_escaped_quote(bytes, i) {
            in_quotes = !in_quotes;
            i += 1;
            continue;
        }
        if !in_quotes {
            if ch == '(' {
                depth += 1;
                i += 1;
                continue;
            }
            if ch == ')' {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            if depth == 0 && ch == 'O' && i + 2 <= expr.len() && &bytes[i..i + 2] == b"OR" {
                let prev_ok = expr[..i]
                    .chars()
                    .next_back()
                    .is_none_or(|c| c.is_whitespace() || c == ')');
                let next_ok = expr[i + 2..]
                    .chars()
                    .next()
                    .is_none_or(|c| c.is_whitespace() || c == '(');
                if prev_ok && next_ok {
                    branches.push(expr[seg_start..i].trim());
                    i += 2;
                    seg_start = i;
                    continue;
                }
            }
        }
        i += ch.len_utf8();
    }

    branches.push(expr[seg_start..].trim());
    branches
}

fn strip_matching_outer_parens(expr: &str) -> &str {
    let mut s = expr.trim();
    while s.starts_with('(') && s.ends_with(')') {
        let bytes = s.as_bytes();
        let mut in_quotes = false;
        let mut depth: usize = 0;
        let mut matches_end = false;
        let mut i = 0;

        while i < s.len() {
            let ch = s[i..].chars().next().expect("valid utf-8 boundary");
            if ch == '"' && !is_escaped_quote(bytes, i) {
                in_quotes = !in_quotes;
                i += 1;
                continue;
            }
            if !in_quotes {
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        matches_end = i == s.len() - 1;
                        break;
                    }
                }
            }
            i += ch.len_utf8();
        }

        if matches_end {
            s = s[1..s.len() - 1].trim();
        } else {
            break;
        }
    }
    s
}

fn top_level_terms(expr: &str) -> Vec<&str> {
    let bytes = expr.as_bytes();
    let mut terms = Vec::new();
    let mut i = 0;

    while i < expr.len() {
        while i < expr.len() {
            let ch = expr[i..].chars().next().expect("valid utf-8 boundary");
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if i >= expr.len() {
            break;
        }

        let start = i;
        let first = expr[i..].chars().next().expect("valid utf-8 boundary");
        let mut in_quotes = false;
        let mut depth: usize = 0;

        if first == '(' {
            depth = 1;
            i += 1;
            while i < expr.len() && depth > 0 {
                let ch = expr[i..].chars().next().expect("valid utf-8 boundary");
                if ch == '"' && !is_escaped_quote(bytes, i) {
                    in_quotes = !in_quotes;
                    i += 1;
                    continue;
                }
                if !in_quotes {
                    if ch == '(' {
                        depth += 1;
                    } else if ch == ')' {
                        depth -= 1;
                    }
                }
                i += ch.len_utf8();
            }
            terms.push(&expr[start..i]);
        } else {
            while i < expr.len() {
                let ch = expr[i..].chars().next().expect("valid utf-8 boundary");
                if ch == '"' && !is_escaped_quote(bytes, i) {
                    in_quotes = !in_quotes;
                    i += 1;
                    continue;
                }
                if !in_quotes {
                    if ch == '(' {
                        if i == start + 1 && bytes[start] == b'-' {
                            depth += 1;
                            i += 1;
                            continue;
                        } else if depth == 0 {
                            break;
                        } else {
                            depth += 1;
                            i += 1;
                            continue;
                        }
                    }
                    if ch == ')' {
                        if depth > 0 {
                            depth -= 1;
                            i += 1;
                            if depth == 0 {
                                break;
                            }
                            continue;
                        } else {
                            if i == start {
                                i += 1;
                            }
                            break;
                        }
                    }
                    if depth == 0 && ch.is_whitespace() {
                        break;
                    }
                }
                i += ch.len_utf8();
            }
            terms.push(&expr[start..i]);
        }
    }

    terms
}

fn expr_guarantees_issue_qualifier(expr: &str) -> bool {
    let s = strip_matching_outer_parens(expr);
    if s.is_empty() {
        return false;
    }
    let branches = split_top_level_or(s);
    if branches.len() > 1 {
        return branches.iter().all(|b| expr_guarantees_issue_qualifier(b));
    }

    let mut prev_was_not = false;
    for term in top_level_terms(s) {
        if term == "NOT" {
            prev_was_not = true;
            continue;
        }
        if term == "AND" {
            prev_was_not = false;
            continue;
        }
        let negated = prev_was_not;
        prev_was_not = false;
        if negated {
            continue;
        }
        if term.eq_ignore_ascii_case("is:issue") || term.eq_ignore_ascii_case("type:issue") {
            return true;
        }
        if term.starts_with('(') && term.ends_with(')') {
            let inner = strip_matching_outer_parens(term);
            if inner.len() < term.len() && expr_guarantees_issue_qualifier(inner) {
                return true;
            }
        }
    }
    false
}

fn expr_has_repo_qualifier(expr: &str) -> bool {
    let s = strip_matching_outer_parens(expr);
    if s.is_empty() {
        return false;
    }
    let branches = split_top_level_or(s);
    if branches.len() > 1 {
        return branches.iter().any(|b| expr_has_repo_qualifier(b));
    }

    let mut prev_was_not = false;
    for term in top_level_terms(s) {
        if term == "NOT" {
            prev_was_not = true;
            continue;
        }
        if term == "AND" {
            prev_was_not = false;
            continue;
        }
        let negated = prev_was_not;
        prev_was_not = false;
        if negated {
            continue;
        }
        if term.len() > 5
            && term[..5].eq_ignore_ascii_case("repo:")
            && !term[5..].trim_matches('"').is_empty()
        {
            return true;
        }
        if term.starts_with('(') && term.ends_with(')') {
            let inner = strip_matching_outer_parens(term);
            if inner.len() < term.len() && expr_has_repo_qualifier(inner) {
                return true;
            }
        }
    }
    false
}

/// Verifies GitHub's `X-Hub-Signature-256` webhook HMAC header using constant-time comparison.
pub fn verify_webhook_signature(secret: &str, payload: &[u8], signature_header: &str) -> bool {
    let Some(hex_sig) = signature_header.trim().strip_prefix("sha256=") else {
        return false;
    };
    let Ok(provided) = hex::decode(hex_sig) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(payload);
    let expected = mac.finalize().into_bytes();
    if provided.len() != expected.len() {
        return false;
    }
    bool::from(provided.as_slice().ct_eq(expected.as_slice()))
}
