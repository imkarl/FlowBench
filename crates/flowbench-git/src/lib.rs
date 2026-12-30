use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use flowbench_core::{
    IntegrationStrategy, SOURCE_KIND_GITHUB_ISSUE, WorktreeBootstrapConfig, WorktreeSyncMode,
    WorktreeSyncRule, make_branch_name_for_source, make_worktree_dir_name,
};
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;

/// Common gitignored local configuration files hydrated via Copy-on-Write (`copy_cow`).
const DEFAULT_LOCAL_CONFIG_FILES: &[&str] = &[
    ".env",
    ".env.local",
    ".env.development",
    ".env.development.local",
    ".env.test",
    ".env.test.local",
    "CLAUDE.local.md",
    "AGENTS.local.md",
    ".claude/settings.local.json",
    "local.properties",
    ".npmrc",
    ".yarnrc.yml",
    ".tool-versions",
    ".mise.local.toml",
];

/// Common gitignored third-party/vendored dependency directories hydrated via `shallow_symlink`
/// (creating a real directory in the worktree and symlinking direct children while skipping
/// mutable build subdirectories).
const DEFAULT_VENDOR_DIRS: &[&str] = &["Vendor", "vendor", "third_party", "Pods"];

/// Entry names automatically skipped during `auto_hydrate` and inside `shallow_symlink`
/// directories so concurrent worktrees never share mutable build/cache state.
const MUTABLE_AND_IGNORED_CHILD_NAMES: &[&str] = &[
    "build",
    ".build",
    "target",
    "tmp",
    "temp",
    "dist",
    "out",
    ".cache",
    "cache",
    ".next",
    ".nuxt",
    ".turbo",
    ".venv",
    "venv",
    "__pycache__",
    "DerivedData",
    ".swiftpm",
    ".DS_Store",
    ".git",
    ".flowbench",
];

const MAX_GLOB_MATCHES: usize = 256;
const GIT_FETCH_TIMEOUT: Duration = Duration::from_secs(30);

/// Per-repository async lock serializing fast local `.git` metadata mutations (`worktree add`,
/// `worktree prune`, `branch -D`, `rebase`/`merge`, `info/exclude`) so concurrent work items
/// never collide on `.git/*.lock` while long-running network/disk I/O stays outside this lock.
fn repo_lock(local_repo_path: &Path) -> Arc<AsyncMutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let canonical =
        fs::canonicalize(local_repo_path).unwrap_or_else(|_| local_repo_path.to_path_buf());
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().expect("repo lock map poisoned");
    guard
        .entry(canonical)
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

/// Separate per-repository lock serializing remote network operations (`git fetch`, `git push`)
/// so slow network round-trips never block local worktree cleanup, deletion, or branch mutations.
fn repo_network_lock(local_repo_path: &Path) -> Arc<AsyncMutex<()>> {
    static NET_LOCKS: OnceLock<StdMutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let canonical =
        fs::canonicalize(local_repo_path).unwrap_or_else(|_| local_repo_path.to_path_buf());
    let map = NET_LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().expect("repo network lock map poisoned");
    guard
        .entry(canonical)
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

/// Safely removes a file, symlink, or directory tree on Tokio's blocking thread pool so large
/// worktree or artifact deletions never stall async worker threads.
pub async fn remove_path_blocking(path: PathBuf) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || remove_path_sync(&path))
        .await
        .map_err(|err| std::io::Error::other(format!("remove_path_blocking task failed: {err}")))?
}

fn remove_path_sync(path: &Path) -> std::io::Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        fs::remove_file(path)
    } else {
        fs::remove_dir_all(path)
    }
}

/// Returns true if `candidate` refers to `local_repo_path` itself or an ancestor directory of it.
pub fn is_path_targeting_main_repo(local_repo_path: &Path, candidate: &Path) -> bool {
    let canonical_repo = fs::canonicalize(local_repo_path).ok();
    let canonical_candidate = fs::canonicalize(candidate).ok();
    match (canonical_repo, canonical_candidate) {
        (Some(repo_abs), Some(cand_abs)) => repo_abs == cand_abs || repo_abs.starts_with(&cand_abs),
        _ => candidate == local_repo_path || local_repo_path.starts_with(candidate),
    }
}

/// Best-effort read-only `git fetch origin <default_branch>` executed outside `repo_lock`
/// with non-interactive env and bounded timeout so a slow/unreachable remote never blocks
/// unrelated local worktree or delete operations. Returns whether an `origin` remote exists.
async fn fetch_default_branch_best_effort(local_repo_path: &Path, default_branch: &str) -> bool {
    let has_origin = git_succeeds(local_repo_path, &["remote", "get-url", "origin"]).await;
    if !has_origin {
        return false;
    }
    let net_lock = repo_network_lock(local_repo_path);
    let _net_guard = net_lock.lock().await;
    let mut cmd = Command::new("git");
    cmd.args(["fetch", "origin", default_branch])
        .current_dir(local_repo_path)
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    let _ = tokio::time::timeout(GIT_FETCH_TIMEOUT, cmd.output()).await;
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeHydratedEntry {
    pub path: String,
    pub mode: WorktreeSyncMode,
    pub source: String,
    #[serde(default)]
    pub linked_children: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub worktree_path: PathBuf,
    pub branch_name: String,
    pub base_commit_sha: String,
    pub head_commit_sha: String,
    #[serde(default)]
    pub hydrated_entries: Vec<WorktreeHydratedEntry>,
}

/// Formats a concise human-readable summary of hydrated worktree entries for UI checkpoints.
pub fn format_hydration_summary(entries: &[WorktreeHydratedEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let parts: Vec<String> = entries
        .iter()
        .map(|entry| {
            if entry.mode == WorktreeSyncMode::ShallowSymlink && entry.linked_children > 0 {
                format!(
                    "{} ({}, {} 项)",
                    entry.path,
                    entry.mode.as_str(),
                    entry.linked_children
                )
            } else {
                format!("{} ({})", entry.path, entry.mode.as_str())
            }
        })
        .collect();
    Some(parts.join(", "))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffFileStat {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeDiff {
    pub branch_name: String,
    pub base_commit_sha: String,
    pub head_commit_sha: String,
    pub diff_text: String,
    pub files: Vec<DiffFileStat>,
    pub total_additions: u64,
    pub total_deletions: u64,
    pub untracked_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub sha: String,
    pub subject: String,
    /// Message below the subject line; empty for single-line messages.
    pub body: String,
    pub authored_at: String,
    pub committed_at: String,
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .await
        .with_context(|| format!("failed to invoke git {:?} in {}", args, cwd.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(anyhow!(
            "git {} failed (code {:?}): {} {}",
            args.join(" "),
            out.status.code(),
            stderr,
            stdout
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn git_succeeds(cwd: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Validates that `local_repo_path` is a readable git repository.
pub async fn verify_local_repo(local_repo_path: &Path) -> Result<()> {
    if !local_repo_path.exists() {
        return Err(anyhow!(
            "local repository path does not exist: {}",
            local_repo_path.display()
        ));
    }
    run_git(local_repo_path, &["rev-parse", "--git-dir"]).await?;
    Ok(())
}

/// Creates or reuses an isolated git worktree + `flowbench/issue-<N>-<slug>` branch
/// without modifying the main repository's working tree, registers `.flowbench/` inside git's
/// `info/exclude`, hydrates safe gitignored assets, and runs optional `post_create_hook`.
#[allow(clippy::too_many_arguments)]
pub async fn ensure_worktree(
    local_repo_path: &Path,
    default_branch: &str,
    worktree_root: &Path,
    issue_number: i64,
    issue_title: &str,
    post_create_hook: Option<&str>,
    bootstrap: &WorktreeBootstrapConfig,
) -> Result<WorktreeInfo> {
    ensure_worktree_for_source(
        local_repo_path,
        default_branch,
        worktree_root,
        SOURCE_KIND_GITHUB_ISSUE,
        issue_number,
        issue_title,
        post_create_hook,
        bootstrap,
    )
    .await
}

/// Creates or reuses an isolated git worktree and branch namespaced by `source_kind`
/// (`issue-<N>` for GitHub issues, `problem-<N>` for manual problem descriptions).
#[allow(clippy::too_many_arguments)]
pub async fn ensure_worktree_for_source(
    local_repo_path: &Path,
    default_branch: &str,
    worktree_root: &Path,
    source_kind: &str,
    item_number: i64,
    item_title: &str,
    post_create_hook: Option<&str>,
    bootstrap: &WorktreeBootstrapConfig,
) -> Result<WorktreeInfo> {
    verify_local_repo(local_repo_path).await?;
    fs::create_dir_all(worktree_root)
        .with_context(|| format!("create worktree root {}", worktree_root.display()))?;

    let branch_name = make_branch_name_for_source(source_kind, item_number, item_title);
    let wt_path = worktree_root.join(make_worktree_dir_name(source_kind, item_number));

    // Safe read-only fetch outside `repo_lock` so slow network fetches never block deletes/cleanups.
    let has_origin = fetch_default_branch_best_effort(local_repo_path, default_branch).await;

    let (base_commit_sha, created_fresh) = {
        let lock = repo_lock(local_repo_path);
        let _repo_guard = lock.lock().await;

        // Determine best base ref: pick the newer tip between local `<default_branch>` and
        // `origin/<default_branch>` so locally-landed commits are preserved while still tracking upstream.
        let local_ref = format!("refs/heads/{default_branch}");
        let origin_ref = format!("refs/remotes/origin/{default_branch}");
        let local_sha = run_git(local_repo_path, &["rev-parse", "--verify", &local_ref])
            .await
            .ok();
        let origin_sha = if has_origin {
            run_git(local_repo_path, &["rev-parse", "--verify", &origin_ref])
                .await
                .ok()
        } else {
            None
        };

        let base_ref = match (local_sha, origin_sha) {
            (Some(l), Some(o)) => {
                if l == o {
                    default_branch.to_string()
                } else if git_succeeds(local_repo_path, &["merge-base", "--is-ancestor", &l, &o])
                    .await
                {
                    format!("origin/{default_branch}")
                } else {
                    // Local default_branch is ahead of origin (or diverged locally): build on local default_branch
                    default_branch.to_string()
                }
            }
            (Some(_), None) => default_branch.to_string(),
            (None, Some(_)) => format!("origin/{default_branch}"),
            (None, None) => "HEAD".to_string(),
        };

        let base_commit_sha = run_git(local_repo_path, &["rev-parse", &base_ref]).await?;

        let wt_str = wt_path.to_string_lossy().to_string();
        let mut created_fresh = false;

        if wt_path.exists()
            && git_succeeds(&wt_path, &["rev-parse", "--is-inside-work-tree"]).await
        {
            // Reuse existing valid worktree
        } else {
            if wt_path.exists() || wt_path.symlink_metadata().is_ok() {
                let _ = remove_path_blocking(wt_path.clone()).await;
            }
            let branch_exists = git_succeeds(
                local_repo_path,
                &["show-ref", "--verify", &format!("refs/heads/{branch_name}")],
            )
            .await;

            if branch_exists {
                run_git(local_repo_path, &["worktree", "add", &wt_str, &branch_name]).await?;
            } else {
                run_git(
                    local_repo_path,
                    &[
                        "worktree",
                        "add",
                        "--no-track",
                        "-b",
                        &branch_name,
                        &wt_str,
                        &base_ref,
                    ],
                )
                .await?;
            }
            created_fresh = true;
        }

        ensure_flowbench_git_exclude(&wt_path).await?;
        (base_commit_sha, created_fresh)
    };

    // Hydration and user post-create hooks operate strictly inside the isolated worktree and run
    // outside `repo_lock` so they never stall concurrent deletes, cleanups, or other worktrees.
    fs::create_dir_all(wt_path.join(".flowbench"))?;

    let hydrated_entries = hydrate_worktree(local_repo_path, &wt_path, bootstrap).await?;

    let actual_branch = run_git(&wt_path, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .unwrap_or(branch_name);

    if created_fresh && let Some(hook) = post_create_hook.map(str::trim).filter(|s| !s.is_empty()) {
        let main_repo_abs =
            fs::canonicalize(local_repo_path).unwrap_or_else(|_| local_repo_path.to_path_buf());
        let wt_abs = fs::canonicalize(&wt_path).unwrap_or_else(|_| wt_path.clone());
        let output = Command::new("/bin/sh")
            .args(["-c", hook])
            .current_dir(&wt_path)
            .env("FLOWBENCH_MAIN_REPO_PATH", &main_repo_abs)
            .env("FLOWBENCH_WORKTREE_PATH", &wt_abs)
            .env("FLOWBENCH_BRANCH_NAME", &actual_branch)
            .env("FLOWBENCH_DEFAULT_BRANCH", default_branch)
            .env("FLOWBENCH_SOURCE_KIND", source_kind)
            .env("FLOWBENCH_ITEM_NUMBER", item_number.to_string())
            .output()
            .await
            .context("failed to run post_worktree_create hook")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            let excerpt: String = detail.chars().take(600).collect();
            if excerpt.is_empty() {
                return Err(anyhow!(
                    "post_worktree_create hook exited with code {:?}",
                    output.status.code()
                ));
            }
            return Err(anyhow!(
                "post_worktree_create hook exited with code {:?}: {}",
                output.status.code(),
                excerpt
            ));
        }
    }

    let head_commit_sha = run_git(&wt_path, &["rev-parse", "HEAD"]).await?;

    Ok(WorktreeInfo {
        worktree_path: wt_path,
        branch_name: actual_branch,
        base_commit_sha,
        head_commit_sha,
        hydrated_entries,
    })
}

/// Idempotently hydrates safe gitignored local configs and dependency directories from the main
/// repository into `worktree_path`.
///
/// Safety invariants:
/// - Only operates on safe relative paths (rejects absolute paths, `..`, `.git`, `.flowbench`).
/// - Never overwrites existing files/directories/symlinks in `worktree_path`.
/// - Never shadows git-tracked files (`git ls-files`) and only hydrates gitignored paths
///   (`git check-ignore`) so `git status` remains completely clean.
/// - `shallow_symlink` creates a real directory in `worktree_path` and symlinks eligible direct
///   children while automatically skipping mutable build subdirectories (`build`, `.build`,
///   `target`, `tmp`, `dist`, `out`, `.cache`, `DerivedData`, `__pycache__`, etc.).
pub async fn hydrate_worktree(
    local_repo_path: &Path,
    worktree_path: &Path,
    config: &WorktreeBootstrapConfig,
) -> Result<Vec<WorktreeHydratedEntry>> {
    let main_repo_abs =
        fs::canonicalize(local_repo_path).unwrap_or_else(|_| local_repo_path.to_path_buf());

    let mut exclude_set: HashSet<String> = config
        .exclude_names
        .iter()
        .filter_map(|s| normalize_exclude_entry(s))
        .collect();

    let mut candidates: Vec<(WorktreeSyncRule, &'static str, bool)> = Vec::new();

    // Priority 1: explicit sync_rules from FlowBench pipeline config (global or repo override)
    for rule in &config.sync_rules {
        candidates.push((rule.clone(), "sync_rule", false));
    }

    // Priority 2: repo-root .worktreeinclude manifest (worktree version takes precedence over main repo)
    if config.respect_worktreeinclude {
        let include_path = if worktree_path.join(".worktreeinclude").is_file() {
            Some(worktree_path.join(".worktreeinclude"))
        } else if local_repo_path.join(".worktreeinclude").is_file() {
            Some(local_repo_path.join(".worktreeinclude"))
        } else {
            None
        };
        if let Some(manifest_path) = include_path
            && let Ok(content) = fs::read_to_string(&manifest_path)
        {
            let (parsed_rules, parsed_excludes) = parse_worktreeinclude(&content);
            for ex in parsed_excludes {
                exclude_set.insert(ex);
            }
            for rule in parsed_rules {
                candidates.push((rule, "worktreeinclude", false));
            }
        }
    }

    // Priority 3: built-in safe auto-hydration defaults
    if config.auto_hydrate {
        for rel in DEFAULT_LOCAL_CONFIG_FILES {
            candidates.push((
                WorktreeSyncRule {
                    path: (*rel).to_string(),
                    mode: WorktreeSyncMode::CopyCow,
                },
                "auto_hydrate",
                true,
            ));
        }
        for rel in DEFAULT_VENDOR_DIRS {
            candidates.push((
                WorktreeSyncRule {
                    path: (*rel).to_string(),
                    mode: WorktreeSyncMode::ShallowSymlink,
                },
                "auto_hydrate",
                true,
            ));
        }
    }

    let mut handled_paths: HashSet<String> = HashSet::new();
    let mut hydrated: Vec<WorktreeHydratedEntry> = Vec::new();

    for (rule, source, exact_disk_case) in candidates {
        let Some(norm_pattern) = normalize_relative_path(&rule.path) else {
            continue;
        };
        let expanded = expand_pattern_in_repo(local_repo_path, &norm_pattern);

        for rel_path in expanded {
            if !handled_paths.insert(rel_path.clone()) {
                continue;
            }
            if source == "auto_hydrate" && is_excluded_path(&rel_path, &exclude_set) {
                continue;
            }
            if exact_disk_case && !path_exists_with_exact_case(local_repo_path, &rel_path) {
                continue;
            }

            let src_path = local_repo_path.join(&rel_path);
            if !src_path.exists() {
                continue;
            }

            let res = apply_hydration_rule(
                local_repo_path,
                &main_repo_abs,
                worktree_path,
                &rel_path,
                rule.mode,
                source,
                &exclude_set,
            )
            .await;

            match res {
                Ok(Some(entry)) => hydrated.push(entry),
                Ok(None) => {}
                Err(err) => {
                    if source == "sync_rule" {
                        return Err(err).with_context(|| {
                            format!(
                                "hydrate worktree path '{}' (mode {})",
                                rel_path,
                                rule.mode.as_str()
                            )
                        });
                    }
                    // Best-effort for auto_hydrate and .worktreeinclude so a single unreadable
                    // local file never blocks worktree creation.
                }
            }
        }
    }

    Ok(hydrated)
}

async fn apply_hydration_rule(
    local_repo_path: &Path,
    main_repo_abs: &Path,
    worktree_path: &Path,
    rel_path: &str,
    mode: WorktreeSyncMode,
    source: &'static str,
    exclude_set: &HashSet<String>,
) -> Result<Option<WorktreeHydratedEntry>> {
    let src_path = local_repo_path.join(rel_path);
    let dst_path = worktree_path.join(rel_path);

    if mode == WorktreeSyncMode::ShallowSymlink && src_path.is_dir() {
        // Respect existing symlink or non-directory at destination
        if let Ok(meta) = dst_path.symlink_metadata()
            && (meta.file_type().is_symlink() || !meta.is_dir())
        {
            return Ok(None);
        }

        let mut child_names: Vec<String> = Vec::new();
        for entry in fs::read_dir(&src_path)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            child_names.push(name);
        }
        child_names.sort();

        let mut eligible: Vec<(String, PathBuf, PathBuf)> = Vec::new();
        for name in child_names {
            if MUTABLE_AND_IGNORED_CHILD_NAMES.contains(&name.as_str()) {
                continue;
            }
            let child_rel = format!("{rel_path}/{name}");
            if exclude_set.contains(&name) || exclude_set.contains(&child_rel) {
                continue;
            }
            let src_child = src_path.join(&name);
            if !src_child.exists() {
                continue;
            }
            let dst_child = dst_path.join(&name);
            if dst_child.symlink_metadata().is_ok() {
                continue;
            }
            if git_has_tracked_files(worktree_path, &child_rel).await {
                continue;
            }
            if !git_is_ignored(local_repo_path, &child_rel, src_child.is_dir()).await {
                continue;
            }
            let abs_src_child = main_repo_abs.join(&child_rel);
            eligible.push((name, abs_src_child, dst_child));
        }

        if eligible.is_empty() {
            return Ok(None);
        }

        fs::create_dir_all(&dst_path)?;
        for (_name, abs_src_child, dst_child) in &eligible {
            create_symlink(abs_src_child, dst_child)?;
        }

        return Ok(Some(WorktreeHydratedEntry {
            path: rel_path.to_string(),
            mode: WorktreeSyncMode::ShallowSymlink,
            source: source.to_string(),
            linked_children: eligible.len(),
        }));
    }

    // For non-directory ShallowSymlink, fall back to direct Symlink
    let effective_mode = if mode == WorktreeSyncMode::ShallowSymlink {
        WorktreeSyncMode::Symlink
    } else {
        mode
    };

    if dst_path.symlink_metadata().is_ok() {
        return Ok(None);
    }
    if git_has_tracked_files(worktree_path, rel_path).await {
        return Ok(None);
    }
    if !git_is_ignored(local_repo_path, rel_path, src_path.is_dir()).await {
        return Ok(None);
    }

    if let Some(parent) = dst_path.parent() {
        fs::create_dir_all(parent)?;
    }

    match effective_mode {
        WorktreeSyncMode::CopyCow => {
            copy_cow_path(&src_path, &dst_path).await?;
        }
        WorktreeSyncMode::Copy => {
            copy_path_recursive(&src_path, &dst_path)?;
        }
        WorktreeSyncMode::Symlink | WorktreeSyncMode::ShallowSymlink => {
            let abs_src = main_repo_abs.join(rel_path);
            create_symlink(&abs_src, &dst_path)?;
        }
    }

    Ok(Some(WorktreeHydratedEntry {
        path: rel_path.to_string(),
        mode: effective_mode,
        source: source.to_string(),
        linked_children: 0,
    }))
}

fn parse_worktreeinclude(content: &str) -> (Vec<WorktreeSyncRule>, Vec<String>) {
    let mut rules = Vec::new();
    let mut excludes = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('!') {
            if let Some(norm) = normalize_exclude_entry(rest) {
                excludes.push(norm);
            }
            continue;
        }

        let (mode, path_part) = if let Some(rest) = line.strip_prefix("copy_cow:") {
            (WorktreeSyncMode::CopyCow, rest)
        } else if let Some(rest) = line.strip_prefix("shallow_symlink:") {
            (WorktreeSyncMode::ShallowSymlink, rest)
        } else if let Some(rest) = line.strip_prefix("symlink:") {
            (WorktreeSyncMode::Symlink, rest)
        } else if let Some(rest) = line.strip_prefix("copy:") {
            (WorktreeSyncMode::Copy, rest)
        } else {
            (WorktreeSyncMode::CopyCow, line)
        };

        let trimmed = path_part.trim();
        if !trimmed.is_empty() {
            rules.push(WorktreeSyncRule {
                path: trimmed.to_string(),
                mode,
            });
        }
    }

    (rules, excludes)
}

fn normalize_relative_path(raw: &str) -> Option<String> {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    while s.ends_with('/') {
        s.pop();
    }
    if s.is_empty() || s.starts_with('/') {
        return None;
    }

    let mut parts: Vec<String> = Vec::new();
    for comp in Path::new(&s).components() {
        match comp {
            Component::Normal(os) => {
                let seg = os.to_str()?;
                if seg.is_empty() {
                    continue;
                }
                parts.push(seg.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    if parts[0] == ".git" || parts[0] == ".flowbench" {
        return None;
    }
    Some(parts.join("/"))
}

fn normalize_exclude_entry(raw: &str) -> Option<String> {
    normalize_relative_path(raw)
}

fn is_excluded_path(rel_path: &str, exclude_set: &HashSet<String>) -> bool {
    if exclude_set.contains(rel_path) {
        return true;
    }
    if let Some(name) = Path::new(rel_path).file_name().and_then(|n| n.to_str())
        && exclude_set.contains(name)
    {
        return true;
    }
    false
}

/// Checks whether `rel_path` exists inside `root` with the exact filename casing on disk.
/// Prevents macOS case-insensitive filesystems from matching `"Vendor"` when only `"vendor"` exists.
fn path_exists_with_exact_case(root: &Path, rel_path: &str) -> bool {
    let mut current = root.to_path_buf();
    for seg in rel_path.split('/') {
        let Ok(entries) = fs::read_dir(&current) else {
            return false;
        };
        let mut found = false;
        for entry in entries.flatten() {
            if entry.file_name().to_str() == Some(seg) {
                current = entry.path();
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
    }
    true
}

fn expand_pattern_in_repo(repo_root: &Path, norm_pattern: &str) -> Vec<String> {
    if !norm_pattern.contains('*') && !norm_pattern.contains('?') {
        return vec![norm_pattern.to_string()];
    }
    let segments: Vec<&str> = norm_pattern.split('/').collect();
    let mut matches = Vec::new();
    expand_segments(repo_root, &segments, 0, String::new(), &mut matches);
    matches.sort();
    matches
}

fn expand_segments(
    dir: &Path,
    segments: &[&str],
    idx: usize,
    prefix: String,
    out: &mut Vec<String>,
) {
    if out.len() >= MAX_GLOB_MATCHES || idx >= segments.len() {
        return;
    }
    let seg = segments[idx];
    let is_last = idx + 1 == segments.len();

    if !seg.contains('*') && !seg.contains('?') {
        let next_path = dir.join(seg);
        if !next_path.exists() {
            return;
        }
        let next_rel = if prefix.is_empty() {
            seg.to_string()
        } else {
            format!("{prefix}/{seg}")
        };
        if is_last {
            out.push(next_rel);
        } else if next_path.is_dir() {
            expand_segments(&next_path, segments, idx + 1, next_rel, out);
        }
        return;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            Some((name, e.path()))
        })
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path) in names {
        if out.len() >= MAX_GLOB_MATCHES {
            break;
        }
        if name == ".git" || name == ".flowbench" {
            continue;
        }
        if !wildcard_match(seg, &name) {
            continue;
        }
        let next_rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if is_last {
            out.push(next_rel);
        } else if path.is_dir() {
            expand_segments(&path, segments, idx + 1, next_rel, out);
        }
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

async fn git_is_ignored(repo_root: &Path, rel_path: &str, is_dir: bool) -> bool {
    if git_succeeds(repo_root, &["check-ignore", "-q", "--", rel_path]).await {
        return true;
    }
    if is_dir {
        let with_slash = format!("{rel_path}/");
        if git_succeeds(repo_root, &["check-ignore", "-q", "--", &with_slash]).await {
            return true;
        }
    }
    false
}

async fn git_has_tracked_files(worktree_path: &Path, rel_path: &str) -> bool {
    match run_git(worktree_path, &["ls-files", "--", rel_path]).await {
        Ok(out) => !out.trim().is_empty(),
        Err(_) => false,
    }
}

fn create_symlink(src: &Path, dst: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)
            .with_context(|| format!("symlink {} -> {}", dst.display(), src.display()))
    }
    #[cfg(windows)]
    {
        if src.is_dir() {
            std::os::windows::fs::symlink_dir(src, dst)
                .with_context(|| format!("symlink dir {} -> {}", dst.display(), src.display()))
        } else {
            std::os::windows::fs::symlink_file(src, dst)
                .with_context(|| format!("symlink file {} -> {}", dst.display(), src.display()))
        }
    }
}

async fn copy_cow_path(src: &Path, dst: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let ok = Command::new("/bin/cp")
            .arg("-cRP")
            .arg(src)
            .arg(dst)
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return Ok(());
        }
        // Clean up any partial destination created on cross-volume/non-APFS fallback
        if let Ok(meta) = dst.symlink_metadata() {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let _ = fs::remove_dir_all(dst);
            } else {
                let _ = fs::remove_file(dst);
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        let ok = Command::new("cp")
            .arg("--reflink=auto")
            .arg("-a")
            .arg(src)
            .arg(dst)
            .output()
            .await
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return Ok(());
        }
        if let Ok(meta) = dst.symlink_metadata() {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let _ = fs::remove_dir_all(dst);
            } else {
                let _ = fs::remove_file(dst);
            }
        }
    }

    copy_path_recursive(src, dst)
}

fn copy_path_recursive(src: &Path, dst: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src)
        .with_context(|| format!("stat source {}", src.display()))?;

    if meta.file_type().is_symlink() {
        let target = fs::read_link(src)?;
        return create_symlink(&target, dst);
    }

    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_path_recursive(&child_src, &child_dst)?;
        }
        return Ok(());
    }

    fs::copy(src, dst)
        .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
    Ok(())
}

/// Ensures `.flowbench/` is listed in the repository's git `info/exclude` file so temporary
/// progress/contract artifacts never dirty `git status`.
pub async fn ensure_flowbench_git_exclude(worktree_path: &Path) -> Result<()> {
    let exclude_rel = run_git(worktree_path, &["rev-parse", "--git-path", "info/exclude"]).await?;
    let exclude_path = if Path::new(&exclude_rel).is_absolute() {
        PathBuf::from(exclude_rel)
    } else {
        worktree_path.join(exclude_rel)
    };
    if let Some(parent) = exclude_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let existing = fs::read_to_string(&exclude_path).unwrap_or_default();
    if !existing.lines().any(|l| l.trim() == ".flowbench/") {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&exclude_path)?;
        if !existing.is_empty() && !existing.ends_with('\n') {
            writeln!(f)?;
        }
        writeln!(f, ".flowbench/")?;
    }
    Ok(())
}

/// Collects live unified diff and file statistics between `base_ref` and the current worktree state
/// (covering both committed branch changes and uncommitted working tree edits).
pub async fn collect_diff(worktree_path: &Path, base_ref: Option<&str>) -> Result<WorktreeDiff> {
    let head_commit_sha = run_git(worktree_path, &["rev-parse", "HEAD"]).await?;
    let branch_name = run_git(worktree_path, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .unwrap_or_else(|_| "HEAD".to_string());

    let effective_base = match base_ref {
        Some(b) if !b.trim().is_empty() => b.to_string(),
        _ => head_commit_sha.clone(),
    };

    // Unified diff comparing working tree (including commits since base) against base_commit_sha
    let diff_text = run_git(worktree_path, &["diff", &effective_base])
        .await
        .unwrap_or_default();
    let numstat_raw = run_git(worktree_path, &["diff", "--numstat", &effective_base])
        .await
        .unwrap_or_default();
    let name_status_raw = run_git(worktree_path, &["diff", "--name-status", &effective_base])
        .await
        .unwrap_or_default();

    let mut status_map = std::collections::HashMap::new();
    for line in name_status_raw.lines() {
        let mut parts = line.split('\t');
        if let (Some(st), Some(path)) = (parts.next(), parts.next()) {
            status_map.insert(path.to_string(), st.to_string());
        }
    }

    let mut files = Vec::new();
    let mut total_additions = 0u64;
    let mut total_deletions = 0u64;
    for line in numstat_raw.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            let add = parts[0].parse::<u64>().unwrap_or(0);
            let del = parts[1].parse::<u64>().unwrap_or(0);
            let path = parts[2].to_string();
            let status = status_map
                .get(&path)
                .cloned()
                .unwrap_or_else(|| "M".to_string());
            total_additions += add;
            total_deletions += del;
            files.push(DiffFileStat {
                path,
                additions: add,
                deletions: del,
                status,
            });
        }
    }

    let untracked_raw = run_git(
        worktree_path,
        &["ls-files", "--others", "--exclude-standard"],
    )
    .await
    .unwrap_or_default();
    let untracked_files: Vec<String> = untracked_raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();

    Ok(WorktreeDiff {
        branch_name,
        base_commit_sha: effective_base,
        head_commit_sha,
        diff_text,
        files,
        total_additions,
        total_deletions,
        untracked_files,
    })
}

/// Collects a read-only unified diff between two commits directly from the main repository.
/// Used to inspect merged changes after the isolated worktree has been cleaned up.
pub async fn collect_commit_range_diff(
    local_repo_path: &Path,
    base_sha: &str,
    head_sha: &str,
    branch_label: &str,
) -> Result<WorktreeDiff> {
    let range = format!("{base_sha}..{head_sha}");
    let diff_text = run_git(local_repo_path, &["diff", &range]).await?;
    let numstat_raw = run_git(local_repo_path, &["diff", "--numstat", &range])
        .await
        .unwrap_or_default();
    let name_status_raw = run_git(local_repo_path, &["diff", "--name-status", &range])
        .await
        .unwrap_or_default();

    let mut status_map = std::collections::HashMap::new();
    for line in name_status_raw.lines() {
        let mut parts = line.split('\t');
        if let (Some(st), Some(path)) = (parts.next(), parts.next()) {
            status_map.insert(path.to_string(), st.to_string());
        }
    }

    let mut files = Vec::new();
    let mut total_additions = 0u64;
    let mut total_deletions = 0u64;
    for line in numstat_raw.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            let add = parts[0].parse::<u64>().unwrap_or(0);
            let del = parts[1].parse::<u64>().unwrap_or(0);
            let path = parts[2].to_string();
            let status = status_map
                .get(&path)
                .cloned()
                .unwrap_or_else(|| "M".to_string());
            total_additions += add;
            total_deletions += del;
            files.push(DiffFileStat {
                path,
                additions: add,
                deletions: del,
                status,
            });
        }
    }

    Ok(WorktreeDiff {
        branch_name: branch_label.to_string(),
        base_commit_sha: base_sha.to_string(),
        head_commit_sha: head_sha.to_string(),
        diff_text,
        files,
        total_additions,
        total_deletions,
        untracked_files: vec![],
    })
}

/// Lists the commits made on the line of `head`, newest first, leaving out everything reachable
/// from `exclude`. Merge commits and the commits they bring in from the other side are skipped, so
/// merging the default branch into a task branch does not add upstream work to the result.
pub async fn list_own_commits(
    repo_path: &Path,
    head: &str,
    exclude: &[&str],
) -> Result<Vec<CommitInfo>> {
    let mut args = vec!["--first-parent", "--no-merges", head, "--not"];
    args.extend_from_slice(exclude);
    log_commits(repo_path, &args).await
}

async fn log_commits(repo_path: &Path, revisions: &[&str]) -> Result<Vec<CommitInfo>> {
    let mut args = vec!["log", "--format=%H%x1f%aI%x1f%cI%x1f%s%x1f%b%x1e"];
    args.extend_from_slice(revisions);
    args.push("--");
    let raw = run_git(repo_path, &args).await?;
    Ok(raw
        .split('\u{1e}')
        .filter_map(|record| {
            let mut fields = record.trim_start().splitn(5, '\u{1f}');
            Some(CommitInfo {
                sha: fields.next().filter(|s| !s.is_empty())?.to_string(),
                authored_at: fields.next()?.to_string(),
                committed_at: fields.next()?.to_string(),
                subject: fields.next()?.to_string(),
                body: fields.next()?.trim().to_string(),
            })
        })
        .collect())
}

/// Finds what `commits` (newest first) became on `target_ref` after that branch was rebased, or
/// after they were cherry-picked onto it. Both keep the author date and usually the subject, while
/// the content may change through conflicts or fixups, so patches are not compared.
/// Returns `None` unless every commit is found.
pub async fn find_rewritten_commits(
    repo_path: &Path,
    target_ref: &str,
    commits: &[CommitInfo],
) -> Result<Option<Vec<CommitInfo>>> {
    let Some(oldest) = commits.last() else {
        return Ok(None);
    };
    let before_oldest = format!("{}^@", oldest.sha);
    let candidates =
        log_commits(repo_path, &["--no-merges", target_ref, "--not", &before_oldest]).await?;
    Ok(commits
        .iter()
        .map(|c| {
            candidates
                .iter()
                .find(|o| o.authored_at == c.authored_at && o.subject == c.subject)
                .cloned()
        })
        .collect())
}

/// Whether `ancestor` is reachable from `descendant`.
pub async fn is_ancestor(repo_path: &Path, ancestor: &str, descendant: &str) -> bool {
    git_succeeds(
        repo_path,
        &["merge-base", "--is-ancestor", ancestor, descendant],
    )
    .await
}

/// Returns those of the local and `origin` refs of `default_branch` that exist.
pub async fn existing_default_branch_refs(
    local_repo_path: &Path,
    default_branch: &str,
) -> Vec<String> {
    let mut refs = Vec::new();
    for name in [
        format!("refs/heads/{default_branch}"),
        format!("refs/remotes/origin/{default_branch}"),
    ] {
        if git_succeeds(local_repo_path, &["rev-parse", "--verify", &name]).await {
            refs.push(name);
        }
    }
    refs
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SquashSummary {
    pub new_head_sha: String,
    pub original_count: usize,
    /// Original commit subjects ordered oldest -> newest.
    pub subjects: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeIntegrationPrep {
    pub strategy: IntegrationStrategy,
    pub target_branch: String,
    pub target_ref: String,
    pub target_base_sha: String,
    pub had_conflicts: bool,
    pub conflict_files: Vec<String>,
    pub git_status_summary: String,
    pub already_up_to_date: bool,
    #[serde(default)]
    pub squashed_commit_count: usize,
    #[serde(default)]
    pub squashed_commit_subjects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LandOutcome {
    Landed {
        landed_sha: String,
        pushed: bool,
        #[serde(default)]
        auto_merged_files: Vec<String>,
    },
    MainRepoDirty {
        dirty_summary: String,
    },
    DefaultBranchMoved {
        current_default_sha: String,
    },
    LandedLocalButPushFailed {
        landed_sha: String,
        push_error: String,
    },
}

pub async fn head_commit_sha(worktree_path: &Path) -> Result<String> {
    run_git(worktree_path, &["rev-parse", "HEAD"]).await
}

pub async fn push_branch(worktree_path: &Path, branch_name: &str) -> Result<String> {
    run_git(worktree_path, &["push", "-u", "origin", branch_name]).await
}

/// Pushes a specific commit SHA directly from the main repository's object database to
/// `origin/<remote_branch>` without requiring an active worktree or local branch ref.
pub async fn push_commit_to_remote_branch(
    local_repo_path: &Path,
    commit_sha: &str,
    remote_branch: &str,
) -> Result<String> {
    let lock = repo_network_lock(local_repo_path);
    let _guard = lock.lock().await;
    if !git_succeeds(
        local_repo_path,
        &["cat-file", "-e", &format!("{commit_sha}^{{commit}}")],
    )
    .await
    {
        return Err(anyhow!(
            "本地仓库中未找到提交 '{}'，无法推送到远端分支 '{}'",
            &commit_sha[..commit_sha.len().min(8)],
            remote_branch
        ));
    }
    let refspec = format!("{commit_sha}:refs/heads/{remote_branch}");
    let out = run_git_non_interactive(local_repo_path, &["push", "origin", &refspec]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(anyhow!(
            "git push origin {} failed (code {:?}): {}",
            refspec,
            out.status.code(),
            detail
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Returns true if `commit_sha` is already reachable from `refs/remotes/origin/<default_branch>`.
pub async fn is_commit_on_remote_default_branch(
    local_repo_path: &Path,
    default_branch: &str,
    commit_sha: &str,
) -> bool {
    let origin_ref = format!("refs/remotes/origin/{default_branch}");
    git_succeeds(local_repo_path, &["rev-parse", "--verify", &origin_ref]).await
        && git_succeeds(
            local_repo_path,
            &["merge-base", "--is-ancestor", commit_sha, &origin_ref],
        )
        .await
}

pub async fn push_default_branch_only(
    local_repo_path: &Path,
    default_branch: &str,
) -> Result<String> {
    let lock = repo_network_lock(local_repo_path);
    let _guard = lock.lock().await;
    let out = run_git_non_interactive(local_repo_path, &["push", "origin", default_branch]).await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(anyhow!(
            "git push origin {} failed (code {:?}): {}",
            default_branch,
            out.status.code(),
            detail
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn run_git_non_interactive(cwd: &Path, args: &[&str]) -> Result<std::process::Output> {
    Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .with_context(|| format!("failed to invoke git {:?} in {}", args, cwd.display()))
}

async fn git_path_exists(cwd: &Path, git_rel_path: &str) -> bool {
    let Ok(rel) = run_git(cwd, &["rev-parse", "--git-path", git_rel_path]).await else {
        return false;
    };
    let p = Path::new(&rel);
    if p.is_absolute() {
        p.exists()
    } else {
        cwd.join(p).exists()
    }
}

pub async fn is_rebase_in_progress(worktree_path: &Path) -> bool {
    git_path_exists(worktree_path, "rebase-merge").await
        || git_path_exists(worktree_path, "rebase-apply").await
}

pub async fn is_merge_in_progress(worktree_path: &Path) -> bool {
    git_path_exists(worktree_path, "MERGE_HEAD").await
}

/// Lists modified, staged, or untracked files in a worktree, excluding internal `.flowbench/` paths.
pub async fn worktree_uncommitted_files(worktree_path: &Path) -> Result<Vec<String>> {
    let out = Command::new("git")
        .args(["status", "--porcelain=v1", "-z", "-uall"])
        .current_dir(worktree_path)
        .output()
        .await
        .with_context(|| format!("failed to run git status in {}", worktree_path.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!("git status failed: {stderr}"));
    }

    let mut files = Vec::new();
    let mut entries = out.stdout.split(|b| *b == 0);
    while let Some(raw_entry) = entries.next() {
        if raw_entry.len() < 4 {
            continue;
        }
        let xy = &raw_entry[..2];
        let is_rename_or_copy = xy[0] == b'R' || xy[0] == b'C' || xy[1] == b'R' || xy[1] == b'C';
        let path = String::from_utf8_lossy(&raw_entry[3..]).to_string();
        if is_rename_or_copy {
            // Skip the trailing original-path entry emitted by `-z` for renames/copies.
            let _ = entries.next();
        }
        if path.is_empty() || path == ".flowbench" || path.starts_with(".flowbench/") {
            continue;
        }
        files.push(path);
    }
    Ok(files)
}

async fn list_unmerged_files(worktree_path: &Path) -> Vec<String> {
    run_git(worktree_path, &["diff", "--name-only", "--diff-filter=U"])
        .await
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

async fn resolve_integration_target(
    local_repo_path: &Path,
    default_branch: &str,
    push_default_branch: bool,
) -> Result<(String, String)> {
    let local_ref = format!("refs/heads/{default_branch}");
    let origin_ref = format!("refs/remotes/origin/{default_branch}");

    let local_sha = run_git(local_repo_path, &["rev-parse", "--verify", &local_ref])
        .await
        .ok();
    let origin_sha = run_git(local_repo_path, &["rev-parse", "--verify", &origin_ref])
        .await
        .ok();

    match (local_sha, origin_sha) {
        (Some(l), Some(o)) => {
            if l == o {
                Ok((default_branch.to_string(), l))
            } else if git_succeeds(local_repo_path, &["merge-base", "--is-ancestor", &l, &o]).await
            {
                // origin/<default_branch> is strictly ahead of local <default_branch>
                Ok((format!("origin/{default_branch}"), o))
            } else if git_succeeds(local_repo_path, &["merge-base", "--is-ancestor", &o, &l]).await
            {
                // local <default_branch> is ahead of origin/<default_branch>; keep local commits
                Ok((default_branch.to_string(), l))
            } else if push_default_branch {
                Err(anyhow!(
                    "本地默认分支 '{}' ({}) 与远端 'origin/{}' ({}) 已分叉，无法安全同步推送，请先在主仓同步后再试",
                    default_branch,
                    &l[..l.len().min(8)],
                    default_branch,
                    &o[..o.len().min(8)]
                ))
            } else {
                // Diverged while only landing locally: preserve local default_branch commits
                Ok((default_branch.to_string(), l))
            }
        }
        (Some(l), None) => Ok((default_branch.to_string(), l)),
        (None, Some(o)) => Ok((format!("origin/{default_branch}"), o)),
        (None, None) => Err(anyhow!(
            "仓库中不存在默认分支 '{}' 或 'origin/{}'",
            default_branch,
            default_branch
        )),
    }
}

/// Squashes multiple commits on `worktree_path`'s current branch since the merge-base with
/// `base_ref_or_sha` into a single commit using the earliest own commit's message.
///
/// Returns `Ok(None)` without modifying git history when the branch has 0 or 1 commits above
/// `merge-base`, or when the net tree diff against `merge-base` is empty.
pub async fn squash_branch_commits_onto(
    worktree_path: &Path,
    base_ref_or_sha: &str,
) -> Result<Option<SquashSummary>> {
    let merge_base = run_git(worktree_path, &["merge-base", "HEAD", base_ref_or_sha]).await?;
    let orig_head = head_commit_sha(worktree_path).await?;
    if orig_head == merge_base {
        return Ok(None);
    }

    let range = format!("{merge_base}..HEAD");
    let count: usize = run_git(worktree_path, &["rev-list", "--count", &range])
        .await?
        .trim()
        .parse()
        .unwrap_or(0);
    if count <= 1 {
        return Ok(None);
    }

    let head_tree = run_git(worktree_path, &["rev-parse", "HEAD^{tree}"]).await?;
    let base_tree = run_git(worktree_path, &["rev-parse", &format!("{merge_base}^{{tree}}")]).await?;
    if head_tree == base_tree {
        return Ok(None);
    }

    let mut own = list_own_commits(worktree_path, "HEAD", &[&merge_base]).await?;
    own.reverse();
    let subjects: Vec<String> = own.iter().map(|c| c.subject.clone()).collect();
    let (primary_sha, message) = if let Some(first) = own.first() {
        let msg = if first.body.is_empty() {
            first.subject.clone()
        } else {
            format!("{}\n\n{}", first.subject, first.body)
        };
        (first.sha.clone(), msg)
    } else {
        let raw = run_git(worktree_path, &["log", "-1", "--format=%B", "HEAD"]).await?;
        (orig_head.clone(), raw)
    };

    let author_meta = run_git(worktree_path, &["log", "-1", "--format=%an%x1f%ae", &primary_sha])
        .await
        .ok();
    let (author_name, author_email) = author_meta
        .as_deref()
        .and_then(|raw| raw.split_once('\u{1f}'))
        .map(|(n, e)| (n.trim().to_string(), e.trim().to_string()))
        .unwrap_or_default();

    let reset_out = run_git_non_interactive(worktree_path, &["reset", "--soft", &merge_base]).await?;
    if !reset_out.status.success() {
        let stderr = String::from_utf8_lossy(&reset_out.stderr).trim().to_string();
        return Err(anyhow!("git reset --soft {merge_base} failed: {stderr}"));
    }

    let mut commit_cmd = Command::new("git");
    commit_cmd
        .args(["commit", "--no-verify", "-m", &message])
        .current_dir(worktree_path)
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_TERMINAL_PROMPT", "0");
    if !author_name.is_empty() {
        commit_cmd.env("GIT_AUTHOR_NAME", &author_name);
    }
    if !author_email.is_empty() {
        commit_cmd.env("GIT_AUTHOR_EMAIL", &author_email);
    }
    let commit_out = commit_cmd
        .output()
        .await
        .with_context(|| format!("failed to invoke git commit in {}", worktree_path.display()))?;
    if !commit_out.status.success() {
        let _ = run_git_non_interactive(worktree_path, &["reset", "--soft", &orig_head]).await;
        let stderr = String::from_utf8_lossy(&commit_out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&commit_out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(anyhow!("squash git commit failed: {detail}"));
    }

    let new_head_sha = head_commit_sha(worktree_path).await?;
    Ok(Some(SquashSummary {
        new_head_sha,
        original_count: count,
        subjects,
    }))
}

/// Prepares a worktree for integration onto `default_branch` by optionally squashing multiple
/// branch commits into one and then executing `git rebase` or `git merge --no-ff` inside the
/// isolated worktree (never touching the main repository).
///
/// If conflicts arise, leaves the worktree in the paused rebase/merge state with `had_conflicts = true`
/// so the configured Integration Check Agent can resolve them and run verification.
pub async fn prepare_worktree_integration(
    local_repo_path: &Path,
    worktree_path: &Path,
    default_branch: &str,
    strategy: IntegrationStrategy,
    push_default_branch: bool,
    squash_commits: bool,
) -> Result<WorktreeIntegrationPrep> {
    // Perform best-effort remote fetch outside `repo_lock` so slow network fetches never block deletes/cleanups.
    fetch_default_branch_best_effort(local_repo_path, default_branch).await;

    let lock = repo_lock(local_repo_path);
    let _guard = lock.lock().await;

    let (target_ref, target_base_sha) =
        resolve_integration_target(local_repo_path, default_branch, push_default_branch).await?;

    // If a rebase or merge is already paused in the worktree (e.g. rerunning after partial fix),
    // surface its current conflict state cleanly instead of failing with "already in progress".
    if is_rebase_in_progress(worktree_path).await || is_merge_in_progress(worktree_path).await {
        let conflict_files = list_unmerged_files(worktree_path).await;
        let status_summary = run_git(worktree_path, &["status", "--short"])
            .await
            .unwrap_or_default();
        return Ok(WorktreeIntegrationPrep {
            strategy,
            target_branch: default_branch.to_string(),
            target_ref,
            target_base_sha,
            had_conflicts: true,
            conflict_files,
            git_status_summary: status_summary,
            already_up_to_date: false,
            squashed_commit_count: 0,
            squashed_commit_subjects: vec![],
        });
    }

    // Refuse to rebase/merge over uncommitted tracked edits in the worktree
    let dirty_tracked = run_git(
        worktree_path,
        &["status", "--porcelain", "--untracked-files=no"],
    )
    .await
    .unwrap_or_default();
    if !dirty_tracked.is_empty() {
        return Err(anyhow!(
            "隔离 Worktree 存在未提交的追踪文件改动，请先提交或清理后再执行 {}:\n{}",
            strategy.display_label(),
            dirty_tracked
        ));
    }

    // Squash multi-commit task branches into a single commit BEFORE checking `already_up_to_date`
    // or replaying onto `target_ref`, so branches already based on the latest default branch are
    // also collapsed and rebase conflicts only need to be resolved once.
    let (squashed_commit_count, squashed_commit_subjects) = if squash_commits {
        match squash_branch_commits_onto(worktree_path, &target_base_sha).await? {
            Some(summary) => (summary.original_count, summary.subjects),
            None => (0, vec![]),
        }
    } else {
        (0, vec![])
    };

    // If HEAD already contains target_base_sha (e.g. re-running check after manual fix), no new git op needed
    if git_succeeds(
        worktree_path,
        &["merge-base", "--is-ancestor", &target_base_sha, "HEAD"],
    )
    .await
    {
        let status_summary = run_git(worktree_path, &["status", "--short"])
            .await
            .unwrap_or_default();
        return Ok(WorktreeIntegrationPrep {
            strategy,
            target_branch: default_branch.to_string(),
            target_ref,
            target_base_sha,
            had_conflicts: false,
            conflict_files: vec![],
            git_status_summary: status_summary,
            already_up_to_date: true,
            squashed_commit_count,
            squashed_commit_subjects,
        });
    }

    let output = match strategy {
        IntegrationStrategy::Rebase => {
            run_git_non_interactive(worktree_path, &["rebase", &target_ref]).await?
        }
        IntegrationStrategy::Merge => {
            run_git_non_interactive(
                worktree_path,
                &["merge", "--no-ff", "--no-edit", &target_ref],
            )
            .await?
        }
    };

    if output.status.success() {
        let status_summary = run_git(worktree_path, &["status", "--short"])
            .await
            .unwrap_or_default();
        return Ok(WorktreeIntegrationPrep {
            strategy,
            target_branch: default_branch.to_string(),
            target_ref,
            target_base_sha,
            had_conflicts: false,
            conflict_files: vec![],
            git_status_summary: status_summary,
            already_up_to_date: false,
            squashed_commit_count,
            squashed_commit_subjects,
        });
    }

    if is_rebase_in_progress(worktree_path).await || is_merge_in_progress(worktree_path).await {
        let conflict_files = list_unmerged_files(worktree_path).await;
        let status_short = run_git(worktree_path, &["status", "--short"])
            .await
            .unwrap_or_default();
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let git_status_summary = if stderr.is_empty() {
            status_short
        } else {
            let excerpt: String = stderr.chars().take(600).collect();
            format!("{status_short}\n\n{excerpt}")
        };
        return Ok(WorktreeIntegrationPrep {
            strategy,
            target_branch: default_branch.to_string(),
            target_ref,
            target_base_sha,
            had_conflicts: true,
            conflict_files,
            git_status_summary,
            already_up_to_date: false,
            squashed_commit_count,
            squashed_commit_subjects,
        });
    }

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() { stderr } else { stdout };
    Err(anyhow!(
        "git {} {} failed (code {:?}): {}",
        strategy.as_str(),
        target_ref,
        output.status.code(),
        detail
    ))
}

/// Verifies programmatically that the worktree finished rebase/merge cleanly, has no unmerged
/// or uncommitted tracked edits, and includes `target_base_sha` as an ancestor of `HEAD`.
pub async fn verify_worktree_ready_to_land(
    worktree_path: &Path,
    target_base_sha: &str,
) -> Result<String> {
    if is_rebase_in_progress(worktree_path).await {
        return Err(anyhow!(
            "Worktree 仍处于 git rebase 进行中，尚未完成所有冲突解决与 git rebase --continue"
        ));
    }
    if is_merge_in_progress(worktree_path).await {
        return Err(anyhow!(
            "Worktree 仍处于 git merge 进行中，尚未完成冲突解决与 git commit"
        ));
    }
    let unmerged = list_unmerged_files(worktree_path).await;
    if !unmerged.is_empty() {
        return Err(anyhow!(
            "Worktree 仍存在未解决的冲突文件: {}",
            unmerged.join(", ")
        ));
    }
    let dirty_tracked = run_git(
        worktree_path,
        &["status", "--porcelain", "--untracked-files=no"],
    )
    .await
    .unwrap_or_default();
    if !dirty_tracked.is_empty() {
        return Err(anyhow!(
            "Worktree 存在未提交的追踪文件改动，禁止落地到默认分支:\n{}",
            dirty_tracked
        ));
    }
    if !target_base_sha.trim().is_empty()
        && !git_succeeds(
            worktree_path,
            &["merge-base", "--is-ancestor", target_base_sha, "HEAD"],
        )
        .await
    {
        return Err(anyhow!(
            "当前 Worktree HEAD 未包含目标默认分支基线提交 ({})，无法安全 fast-forward 落地",
            &target_base_sha[..target_base_sha.len().min(8)]
        ));
    }
    head_commit_sha(worktree_path).await
}

/// Aborts any in-progress rebase or merge in `worktree_path` so the branch returns to a clean state.
pub async fn abort_worktree_integration(worktree_path: &Path) -> Result<()> {
    if is_rebase_in_progress(worktree_path).await {
        let out = run_git_non_interactive(worktree_path, &["rebase", "--abort"]).await?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(anyhow!("git rebase --abort failed: {stderr}"));
        }
    }
    if is_merge_in_progress(worktree_path).await {
        let out = run_git_non_interactive(worktree_path, &["merge", "--abort"]).await?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(anyhow!("git merge --abort failed: {stderr}"));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct PorcelainEntry {
    index_status: char,
    worktree_status: char,
    path: String,
    orig_path: Option<String>,
}

#[derive(Debug)]
struct PreparedOverlapMerge {
    path: String,
    orig_idx: Option<Vec<u8>>,
    orig_wt: Vec<u8>,
    merged_idx: Option<Vec<u8>>,
    merged_wt: Vec<u8>,
}

async fn run_git_raw_stdout(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .await
        .with_context(|| format!("failed to invoke git {:?} in {}", args, cwd.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!(
            "git {} failed (code {:?}): {}",
            args.join(" "),
            out.status.code(),
            stderr
        ));
    }
    Ok(out.stdout)
}

async fn detect_main_repo_in_progress_op(local_repo_path: &Path) -> Option<String> {
    let mut active_ops = Vec::new();
    if is_rebase_in_progress(local_repo_path).await {
        active_ops.push("rebase");
    }
    if is_merge_in_progress(local_repo_path).await {
        active_ops.push("merge");
    }
    if git_path_exists(local_repo_path, "CHERRY_PICK_HEAD").await {
        active_ops.push("cherry-pick");
    }
    if git_path_exists(local_repo_path, "REVERT_HEAD").await {
        active_ops.push("revert");
    }
    if git_path_exists(local_repo_path, "BISECT_LOG").await {
        active_ops.push("bisect");
    }
    let unmerged = list_unmerged_files(local_repo_path).await;
    if !active_ops.is_empty() && !unmerged.is_empty() {
        Some(format!(
            "主仓正在进行 Git 操作（{}）且存在未解决冲突文件：\n{}",
            active_ops.join(", "),
            unmerged
                .iter()
                .map(|p| format!("  UU {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        ))
    } else if !active_ops.is_empty() {
        Some(format!("主仓正在进行 Git 操作（{}）", active_ops.join(", ")))
    } else if !unmerged.is_empty() {
        Some(format!(
            "主仓存在未解决的合并冲突文件：\n{}",
            unmerged
                .iter()
                .map(|p| format!("  UU {p}"))
                .collect::<Vec<_>>()
                .join("\n")
        ))
    } else {
        None
    }
}

fn parse_nul_paths(raw: &[u8]) -> HashSet<String> {
    raw.split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

fn parse_git_status_porcelain_z(raw: &[u8]) -> Vec<PorcelainEntry> {
    let mut entries = Vec::new();
    let mut iter = raw.split(|b| *b == 0);
    while let Some(chunk) = iter.next() {
        if chunk.len() < 4 {
            continue;
        }
        let x = chunk[0] as char;
        let y = chunk[1] as char;
        // Format is `XY <path>`
        let path = String::from_utf8_lossy(&chunk[3..]).into_owned();
        let orig_path = if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            iter.next()
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
        } else {
            None
        };
        entries.push(PorcelainEntry {
            index_status: x,
            worktree_status: y,
            path,
            orig_path,
        });
    }
    entries
}

fn paths_collide(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
        || b.strip_prefix(a).is_some_and(|rest| rest.starts_with('/'))
}

fn entry_collides_with_incoming(entry: &PorcelainEntry, incoming_files: &HashSet<String>) -> bool {
    incoming_files.iter().any(|inc| {
        paths_collide(&entry.path, inc)
            || entry
                .orig_path
                .as_deref()
                .is_some_and(|orig| paths_collide(orig, inc))
    })
}

async fn git_ls_tree_is_regular_file(
    local_repo_path: &Path,
    rev: &str,
    rel_path: &str,
) -> bool {
    let Ok(out) = run_git(local_repo_path, &["ls-tree", rev, "--", rel_path]).await else {
        return false;
    };
    let Some(first_line) = out.lines().next() else {
        return false;
    };
    let mode = first_line.split_whitespace().next().unwrap_or("");
    matches!(mode, "100644" | "100755")
}

async fn run_git_merge_file_3way(
    temp_dir: &Path,
    ours: &[u8],
    base: &[u8],
    theirs: &[u8],
) -> Option<Vec<u8>> {
    let ours_p = temp_dir.join("ours");
    let base_p = temp_dir.join("base");
    let theirs_p = temp_dir.join("theirs");
    fs::write(&ours_p, ours).ok()?;
    fs::write(&base_p, base).ok()?;
    fs::write(&theirs_p, theirs).ok()?;

    let out = Command::new("git")
        .args([
            "merge-file",
            "-q",
            "-p",
            &ours_p.to_string_lossy(),
            &base_p.to_string_lossy(),
            &theirs_p.to_string_lossy(),
        ])
        .output()
        .await
        .ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
}

async fn prepare_overlap_3way_merges(
    local_repo_path: &Path,
    old_sha: &str,
    new_sha: &str,
    ff_stderr: &str,
) -> std::result::Result<Vec<PreparedOverlapMerge>, String> {
    let incoming_raw = run_git_raw_stdout(
        local_repo_path,
        &["diff", "--name-only", "-z", old_sha, new_sha],
    )
    .await
    .map_err(|e| format!("无法获取待合入变更文件列表: {e}"))?;
    let incoming_files = parse_nul_paths(&incoming_raw);

    let status_raw =
        run_git_raw_stdout(local_repo_path, &["status", "--porcelain=v1", "-z"])
            .await
            .map_err(|e| format!("无法检查主仓工作区状态: {e}"))?;
    let all_entries = parse_git_status_porcelain_z(&status_raw);

    let mut untracked_collisions = Vec::new();
    let mut overlapping_tracked = Vec::new();
    for entry in all_entries {
        if !entry_collides_with_incoming(&entry, &incoming_files) {
            continue;
        }
        if entry.index_status == '?' && entry.worktree_status == '?' {
            untracked_collisions.push(entry.path);
        } else {
            overlapping_tracked.push(entry);
        }
    }

    if !untracked_collisions.is_empty() {
        let listed = untracked_collisions
            .iter()
            .map(|p| format!("  ?? {p}"))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "主仓存在与待合入文件同名的未跟踪文件，无法安全覆盖：\n{listed}"
        ));
    }

    if overlapping_tracked.is_empty() {
        let fallback = if ff_stderr.trim().is_empty() {
            "主仓无法直接 fast-forward 到目标提交".to_string()
        } else {
            ff_stderr.trim().to_string()
        };
        return Err(fallback);
    }

    let temp_dir = tempfile::tempdir()
        .map_err(|e| format!("创建临时三方合并预检目录失败: {e}"))?;

    let mut prepared = Vec::with_capacity(overlapping_tracked.len());
    let mut blocking_lines = Vec::new();

    for entry in overlapping_tracked {
        let status_code = format!("{}{}", entry.index_status, entry.worktree_status);
        let path = entry.path;

        // Only plain tracked modifications (` M`, `M `, `MM`) on regular non-binary files are
        // eligible for conflict-free automatic 3-way merge.
        if entry.orig_path.is_some()
            || !matches!(
                (entry.index_status, entry.worktree_status),
                (' ', 'M') | ('M', ' ') | ('M', 'M')
            )
        {
            blocking_lines.push(format!(
                "  {status_code} {path}（存在删改、新增、重命名或类型变更，需人工处理）"
            ));
            continue;
        }

        if !incoming_files.contains(&path)
            || !git_ls_tree_is_regular_file(local_repo_path, old_sha, &path).await
            || !git_ls_tree_is_regular_file(local_repo_path, new_sha, &path).await
        {
            blocking_lines.push(format!(
                "  {status_code} {path}（存在删除/路径冲突或非普通文件，需人工处理）"
            ));
            continue;
        }

        let full_path = local_repo_path.join(&path);
        let is_regular_on_disk = fs::symlink_metadata(&full_path)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false);
        if !is_regular_on_disk {
            blocking_lines.push(format!(
                "  {status_code} {path}（工作区路径不是普通文件，需人工处理）"
            ));
            continue;
        }

        let Ok(base) = run_git_raw_stdout(local_repo_path, &["show", &format!("{old_sha}:{path}")]).await else {
            blocking_lines.push(format!("  {status_code} {path}（读取基线内容失败）"));
            continue;
        };
        let Ok(theirs) = run_git_raw_stdout(local_repo_path, &["show", &format!("{new_sha}:{path}")]).await else {
            blocking_lines.push(format!("  {status_code} {path}（读取待合入内容失败）"));
            continue;
        };
        let Ok(orig_wt) = fs::read(&full_path) else {
            blocking_lines.push(format!("  {status_code} {path}（读取工作区文件失败）"));
            continue;
        };

        let orig_idx = if entry.index_status == 'M' {
            match run_git_raw_stdout(local_repo_path, &["show", &format!(":{path}")]).await {
                Ok(bytes) => Some(bytes),
                Err(_) => {
                    blocking_lines.push(format!("  {status_code} {path}（读取暂存区内容失败）"));
                    continue;
                }
            }
        } else {
            None
        };

        // Guard against binary files (Git's NUL-byte heuristic)
        let is_binary = base.contains(&0)
            || theirs.contains(&0)
            || orig_wt.contains(&0)
            || orig_idx.as_ref().is_some_and(|b| b.contains(&0));
        if is_binary {
            blocking_lines.push(format!(
                "  {status_code} {path}（二进制文件不支持自动三方合并）"
            ));
            continue;
        }

        match (entry.index_status, entry.worktree_status) {
            (' ', 'M') => {
                match run_git_merge_file_3way(temp_dir.path(), &orig_wt, &base, &theirs).await {
                    Some(merged_wt) => prepared.push(PreparedOverlapMerge {
                        path,
                        orig_idx: None,
                        orig_wt,
                        merged_idx: None,
                        merged_wt,
                    }),
                    None => blocking_lines.push(format!(
                        "  {status_code} {path}（与待合入改动存在行级冲突）"
                    )),
                }
            }
            ('M', ' ') => {
                let Some(idx_bytes) = orig_idx else {
                    blocking_lines.push(format!("  {status_code} {path}（缺少暂存区内容）"));
                    continue;
                };
                match run_git_merge_file_3way(temp_dir.path(), &idx_bytes, &base, &theirs).await {
                    Some(merged_idx) => prepared.push(PreparedOverlapMerge {
                        path,
                        orig_idx: Some(idx_bytes),
                        orig_wt,
                        merged_wt: merged_idx.clone(),
                        merged_idx: Some(merged_idx),
                    }),
                    None => blocking_lines.push(format!(
                        "  {status_code} {path}（暂存区与待合入改动存在行级冲突）"
                    )),
                }
            }
            ('M', 'M') => {
                let Some(idx_bytes) = orig_idx else {
                    blocking_lines.push(format!("  {status_code} {path}（缺少暂存区内容）"));
                    continue;
                };
                let Some(merged_idx) =
                    run_git_merge_file_3way(temp_dir.path(), &idx_bytes, &base, &theirs).await
                else {
                    blocking_lines.push(format!(
                        "  {status_code} {path}（暂存区与待合入改动存在行级冲突）"
                    ));
                    continue;
                };
                let Some(merged_wt) =
                    run_git_merge_file_3way(temp_dir.path(), &orig_wt, &idx_bytes, &merged_idx)
                        .await
                else {
                    blocking_lines.push(format!(
                        "  {status_code} {path}（工作区未暂存改动与待合入改动存在行级冲突）"
                    ));
                    continue;
                };
                prepared.push(PreparedOverlapMerge {
                    path,
                    orig_idx: Some(idx_bytes),
                    orig_wt,
                    merged_idx: Some(merged_idx),
                    merged_wt,
                });
            }
            _ => unreachable!(),
        }
    }

    if !blocking_lines.is_empty() {
        return Err(format!(
            "主仓以下重叠文件无法自动无冲突合并（已完整保留主仓原状）：\n{}",
            blocking_lines.join("\n")
        ));
    }

    Ok(prepared)
}

async fn restore_overlap_originals(local_repo_path: &Path, items: &[PreparedOverlapMerge]) {
    for item in items {
        let full_path = local_repo_path.join(&item.path);
        if let Some(orig_idx) = &item.orig_idx {
            let _ = fs::write(&full_path, orig_idx);
            let _ = run_git_non_interactive(local_repo_path, &["add", "--", &item.path]).await;
        }
        let _ = fs::write(&full_path, &item.orig_wt);
    }
}

/// Safely fast-forwards the repository's local `default_branch` to the verified `worktree_path`
/// HEAD commit (`verified_head_sha`) using a 3-tier safety strategy when `default_branch` is
/// checked out in the main repository:
/// 1. Native `git merge --ff-only` directly (succeeds automatically without touching unrelated
///    dirty/staged/partially-staged files, and never mutates `refs/stash`).
/// 2. If overlapping files exist, runs a read-only `git merge-file` 3-way precheck on ONLY the
///    overlapping regular text files; if every overlapping file merges cleanly without conflicts,
///    resets only those overlapping files, fast-forwards `default_branch`, and restores the merged
///    index/worktree state cleanly (rolling back atomically on any unexpected failure).
/// 3. If the main repo has an in-progress git operation, untracked path collision, binary/delete
///    overlap, or real line-level conflict, leaves the main repo 100% untouched and returns
///    `LandOutcome::MainRepoDirty` with a targeted list of only the blocking items.
///
/// Only pushes to `origin/<default_branch>` when `push_default_branch` is explicitly true.
pub async fn land_worktree_to_default_branch(
    local_repo_path: &Path,
    worktree_path: &Path,
    default_branch: &str,
    verified_head_sha: &str,
    push_default_branch: bool,
) -> Result<LandOutcome> {
    let lock = repo_lock(local_repo_path);
    let _guard = lock.lock().await;

    let current_wt_head = head_commit_sha(worktree_path).await?;
    if current_wt_head != verified_head_sha {
        return Err(anyhow!(
            "Worktree HEAD 已变化（校验版本 {}，当前 {}），请重新执行合入校验",
            &verified_head_sha[..verified_head_sha.len().min(8)],
            &current_wt_head[..current_wt_head.len().min(8)]
        ));
    }

    let local_ref = format!("refs/heads/{default_branch}");
    let current_default_sha = run_git(local_repo_path, &["rev-parse", "--verify", &local_ref])
        .await
        .ok();
    if let Some(ref cur_sha) = current_default_sha
        && !git_succeeds(
            local_repo_path,
            &["merge-base", "--is-ancestor", cur_sha, &current_wt_head],
        )
        .await
    {
        return Ok(LandOutcome::DefaultBranchMoved {
            current_default_sha: cur_sha.clone(),
        });
    }

    let main_checked_out_branch = run_git(local_repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await
        .unwrap_or_default();

    let mut auto_merged_files = Vec::new();

    if main_checked_out_branch == default_branch {
        // Tier 3 pre-guard: never touch a main repo mid-operation or with unresolved conflicts
        if let Some(in_progress_reason) = detect_main_repo_in_progress_op(local_repo_path).await {
            return Ok(LandOutcome::MainRepoDirty {
                dirty_summary: in_progress_reason,
            });
        }

        // Tier 1: Direct native fast-forward. Git natively preserves all non-overlapping dirty,
        // staged, and partially-staged files untouched, and aborts atomically on any overlap.
        let merge_out =
            run_git_non_interactive(local_repo_path, &["merge", "--ff-only", &current_wt_head])
                .await?;
        if !merge_out.status.success() {
            let ff_stderr = String::from_utf8_lossy(&merge_out.stderr).trim().to_string();
            let Some(old_sha) = current_default_sha.as_deref() else {
                return Ok(LandOutcome::MainRepoDirty {
                    dirty_summary: ff_stderr,
                });
            };

            // Tier 2: Read-only 3-way conflict precheck on ONLY overlapping tracked text files.
            let prepared = match prepare_overlap_3way_merges(
                local_repo_path,
                old_sha,
                &current_wt_head,
                &ff_stderr,
            )
            .await
            {
                Ok(items) => items,
                Err(blocking_summary) => {
                    return Ok(LandOutcome::MainRepoDirty {
                        dirty_summary: blocking_summary,
                    });
                }
            };

            // Verify no concurrent editor save mutated any overlapping file during precheck.
            for item in &prepared {
                let current_bytes = fs::read(local_repo_path.join(&item.path)).ok();
                if current_bytes.as_deref() != Some(item.orig_wt.as_slice()) {
                    return Ok(LandOutcome::MainRepoDirty {
                        dirty_summary: format!(
                            "主仓重叠文件 `{}` 在合并预检期间发生变化，已安全暂停未修改主仓",
                            item.path
                        ),
                    });
                }
            }

            // Reset ONLY the overlapping paths back to old HEAD (unrelated dirty files untouched).
            let mut checkout_args: Vec<&str> = vec!["checkout", "HEAD", "--"];
            for item in &prepared {
                checkout_args.push(item.path.as_str());
            }
            let co_out = run_git_non_interactive(local_repo_path, &checkout_args).await?;
            if !co_out.status.success() {
                restore_overlap_originals(local_repo_path, &prepared).await;
                let stderr = String::from_utf8_lossy(&co_out.stderr).trim().to_string();
                return Ok(LandOutcome::MainRepoDirty {
                    dirty_summary: format!("准备局部合并重叠文件失败（已回滚主仓原状）：{stderr}"),
                });
            }

            // Execute fast-forward while overlapping files are temporarily at old HEAD.
            let merge_retry =
                run_git_non_interactive(local_repo_path, &["merge", "--ff-only", &current_wt_head])
                    .await?;
            if !merge_retry.status.success() {
                restore_overlap_originals(local_repo_path, &prepared).await;
                let stderr = String::from_utf8_lossy(&merge_retry.stderr)
                    .trim()
                    .to_string();
                return Ok(LandOutcome::MainRepoDirty {
                    dirty_summary: format!("fast-forward 落地失败（已回滚主仓原状）：{stderr}"),
                });
            }

            // Apply precomputed conflict-free 3-way merged contents while preserving staged vs
            // unstaged boundaries for each overlapping file.
            for item in &prepared {
                let full_path = local_repo_path.join(&item.path);
                if let Some(merged_idx) = &item.merged_idx {
                    fs::write(&full_path, merged_idx).with_context(|| {
                        format!("write merged staged content for {}", item.path)
                    })?;
                    let add_out =
                        run_git_non_interactive(local_repo_path, &["add", "--", &item.path])
                            .await?;
                    if !add_out.status.success() {
                        let stderr = String::from_utf8_lossy(&add_out.stderr).trim().to_string();
                        return Err(anyhow!(
                            "已落地提交但恢复重叠文件 '{}' 暂存状态失败: {}",
                            item.path,
                            stderr
                        ));
                    }
                    if item.merged_wt != *merged_idx {
                        fs::write(&full_path, &item.merged_wt).with_context(|| {
                            format!("write merged worktree content for {}", item.path)
                        })?;
                    }
                } else {
                    fs::write(&full_path, &item.merged_wt).with_context(|| {
                        format!("write merged worktree content for {}", item.path)
                    })?;
                }
                auto_merged_files.push(item.path.clone());
            }
        }
    } else {
        // Main repo is on another branch (or detached): fast-forward local default_branch ref
        // without touching main repo's working tree or checked-out branch.
        let refspec = format!("{current_wt_head}:{local_ref}");
        let fetch_out = run_git_non_interactive(local_repo_path, &["fetch", ".", &refspec]).await?;
        if !fetch_out.status.success() {
            let stderr = String::from_utf8_lossy(&fetch_out.stderr).trim().to_string();
            return Err(anyhow!(
                "无法 fast-forward 更新本地分支 '{}': {}",
                default_branch,
                stderr
            ));
        }
    }

    // Release local repo lock before remote network push so deletes/worktree ops never block on network I/O.
    drop(_guard);

    if push_default_branch {
        let net_lock = repo_network_lock(local_repo_path);
        let _net_guard = net_lock.lock().await;
        let push_out =
            run_git_non_interactive(local_repo_path, &["push", "origin", default_branch]).await?;
        if !push_out.status.success() {
            let stderr = String::from_utf8_lossy(&push_out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&push_out.stdout).trim().to_string();
            let push_error = if !stderr.is_empty() { stderr } else { stdout };
            return Ok(LandOutcome::LandedLocalButPushFailed {
                landed_sha: current_wt_head,
                push_error,
            });
        }
        return Ok(LandOutcome::Landed {
            landed_sha: current_wt_head,
            pushed: true,
            auto_merged_files,
        });
    }

    Ok(LandOutcome::Landed {
        landed_sha: current_wt_head,
        pushed: false,
        auto_merged_files,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCleanupReport {
    pub worktree_removed: bool,
    pub worktree_path: Option<String>,
    pub worktree_pruned: bool,
    pub empty_worktree_parent_removed: bool,
    pub branch_deleted: bool,
    pub branch_name: Option<String>,
    pub branch_skipped_reason: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalMergeCheck {
    NotMerged,
    MergedIntoDefault {
        target_ref: String,
        branch_tip_sha: String,
    },
    WorktreeHasUncommittedChanges,
}

/// Returns `<default_branch>` or `origin/<default_branch>`, whichever already contains `commit_sha`.
pub async fn is_commit_ancestor_of_default(
    local_repo_path: &Path,
    default_branch: &str,
    commit_sha: &str,
) -> Option<String> {
    let local_ref = format!("refs/heads/{default_branch}");
    if git_succeeds(local_repo_path, &["rev-parse", "--verify", &local_ref]).await
        && git_succeeds(
            local_repo_path,
            &["merge-base", "--is-ancestor", commit_sha, &local_ref],
        )
        .await
    {
        return Some(default_branch.to_string());
    }

    let origin_ref = format!("refs/remotes/origin/{default_branch}");
    if git_succeeds(local_repo_path, &["rev-parse", "--verify", &origin_ref]).await
        && git_succeeds(
            local_repo_path,
            &["merge-base", "--is-ancestor", commit_sha, &origin_ref],
        )
        .await
    {
        return Some(format!("origin/{default_branch}"));
    }

    None
}

async fn is_branch_patch_merged_via_cherry(
    local_repo_path: &Path,
    target_ref: &str,
    branch_ref: &str,
) -> bool {
    let Ok(out) = run_git(local_repo_path, &["cherry", target_ref, branch_ref]).await else {
        return false;
    };
    let mut saw_minus = false;
    for line in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with("+ ") {
            return false;
        }
        if line.starts_with("- ") {
            saw_minus = true;
        }
    }
    saw_minus
}

async fn check_branch_merged_target(
    local_repo_path: &Path,
    default_branch: &str,
    branch_name: &str,
    tip_sha: &str,
) -> Option<String> {
    if let Some(target) = is_commit_ancestor_of_default(local_repo_path, default_branch, tip_sha).await
    {
        return Some(target);
    }

    let branch_ref = format!("refs/heads/{branch_name}");
    let local_ref = format!("refs/heads/{default_branch}");
    if git_succeeds(local_repo_path, &["rev-parse", "--verify", &local_ref]).await
        && is_branch_patch_merged_via_cherry(local_repo_path, &local_ref, &branch_ref).await
    {
        return Some(default_branch.to_string());
    }

    let origin_ref = format!("refs/remotes/origin/{default_branch}");
    if git_succeeds(local_repo_path, &["rev-parse", "--verify", &origin_ref]).await
        && is_branch_patch_merged_via_cherry(local_repo_path, &origin_ref, &branch_ref).await
    {
        return Some(format!("origin/{default_branch}"));
    }

    None
}

/// Checks (read-only, without network calls) whether a work item's branch has been manually merged
/// into `default_branch` (or `origin/<default_branch>`) outside FlowBench.
///
/// Safety invariants:
/// - Never triggers if `base_commit_sha` and `recorded_head_sha` are missing or identical (no commits made).
/// - Never triggers if an existing worktree has uncommitted edits, untracked files, or an in-progress rebase/merge.
/// - Never triggers if the branch tip was reset back to `base_commit_sha`.
pub async fn check_branch_merged_into_default(
    local_repo_path: &Path,
    default_branch: &str,
    worktree_path: Option<&Path>,
    branch_name: Option<&str>,
    base_commit_sha: Option<&str>,
    recorded_head_sha: Option<&str>,
) -> Result<ExternalMergeCheck> {
    if !local_repo_path.exists()
        || !git_succeeds(local_repo_path, &["rev-parse", "--git-dir"]).await
    {
        return Ok(ExternalMergeCheck::NotMerged);
    }

    let Some(base_sha) = base_commit_sha.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(ExternalMergeCheck::NotMerged);
    };
    let Some(head_sha) = recorded_head_sha.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(ExternalMergeCheck::NotMerged);
    };
    if base_sha == head_sha {
        return Ok(ExternalMergeCheck::NotMerged);
    }

    if let Some(wt) = worktree_path
        && wt.exists()
        && git_succeeds(wt, &["rev-parse", "--is-inside-work-tree"]).await
    {
        if is_rebase_in_progress(wt).await || is_merge_in_progress(wt).await {
            return Ok(ExternalMergeCheck::NotMerged);
        }
        let porcelain = run_git(wt, &["status", "--porcelain"])
            .await
            .unwrap_or_default();
        if !porcelain.is_empty() {
            return Ok(ExternalMergeCheck::WorktreeHasUncommittedChanges);
        }
    }

    if let Some(branch) = branch_name.map(str::trim).filter(|s| !s.is_empty()) {
        if branch == default_branch || branch == "HEAD" {
            return Ok(ExternalMergeCheck::NotMerged);
        }
        let branch_ref = format!("refs/heads/{branch}");
        if let Ok(tip_sha) = run_git(local_repo_path, &["rev-parse", "--verify", &branch_ref]).await
        {
            if tip_sha == base_sha {
                return Ok(ExternalMergeCheck::NotMerged);
            }
            if let Some(target_ref) =
                check_branch_merged_target(local_repo_path, default_branch, branch, &tip_sha).await
            {
                return Ok(ExternalMergeCheck::MergedIntoDefault {
                    target_ref,
                    branch_tip_sha: tip_sha,
                });
            }
            return Ok(ExternalMergeCheck::NotMerged);
        }
    }

    // Branch was already deleted manually; fall back to checking recorded_head_sha ancestry
    if git_succeeds(local_repo_path, &["cat-file", "-e", &format!("{head_sha}^{{commit}}")]).await
        && let Some(target_ref) =
            is_commit_ancestor_of_default(local_repo_path, default_branch, head_sha).await
    {
        return Ok(ExternalMergeCheck::MergedIntoDefault {
            target_ref,
            branch_tip_sha: head_sha.to_string(),
        });
    }

    Ok(ExternalMergeCheck::NotMerged)
}

/// Safely removes an isolated worktree (including `.flowbench/` and build temp files inside it),
/// prunes git worktree admin metadata, removes an empty repo-level parent directory under
/// `managed_worktrees_root`, and deletes the local task branch.
///
/// Safety invariants:
/// - Never removes `local_repo_path` or deletes `default_branch`.
/// - Never deletes a branch that is currently checked out in `local_repo_path`.
/// - When `require_merged_into_default` is true, refuses to delete a branch unless it is merged
///   into `default_branch` (or `origin/<default_branch>`).
/// - When `require_merged_into_default` is false, only force-deletes `flowbench/*` branches (or
///   branches already merged into `default_branch`).
pub async fn cleanup_worktree_and_branch(
    local_repo_path: &Path,
    default_branch: &str,
    worktree_path: Option<&Path>,
    branch_name: Option<&str>,
    managed_worktrees_root: Option<&Path>,
    require_merged_into_default: bool,
) -> Result<WorktreeCleanupReport> {
    let mut report = WorktreeCleanupReport::default();
    let repo_valid = local_repo_path.exists()
        && git_succeeds(local_repo_path, &["rev-parse", "--git-dir"]).await;

    // 1. Remove isolated worktree directory on blocking pool OUTSIDE `repo_lock` so heavy disk
    //    deletions never stall Tokio workers or serialize unrelated git operations.
    let mut blocked_by_main_repo_guard = false;
    if let Some(wt) = worktree_path {
        let wt_str = wt.to_string_lossy().to_string();
        if is_path_targeting_main_repo(local_repo_path, wt) {
            blocked_by_main_repo_guard = true;
            report.warnings.push(format!(
                "安全守卫拒绝删除主仓库目录: {}",
                wt.display()
            ));
        } else {
            let existed = wt.exists() || wt.symlink_metadata().is_ok();
            if existed {
                if let Err(err) = remove_path_blocking(wt.to_path_buf()).await {
                    // Fallback to `git worktree remove --force --force` if direct removal failed.
                    if repo_valid {
                        let lock = repo_lock(local_repo_path);
                        let _guard = lock.lock().await;
                        let _ = run_git(
                            local_repo_path,
                            &["worktree", "remove", "--force", "--force", &wt_str],
                        )
                        .await;
                    }
                    if wt.exists() || wt.symlink_metadata().is_ok() {
                        report
                            .warnings
                            .push(format!("删除 Worktree 目录 {} 失败: {err}", wt.display()));
                    }
                }
                if !wt.exists() && wt.symlink_metadata().is_err() {
                    report.worktree_removed = true;
                    report.worktree_path = Some(wt_str);
                }
            }
        }
    }

    // 2. Acquire `repo_lock` ONLY for fast local git metadata prune & branch deletion (~20-30ms).
    let _repo_guard = if repo_valid {
        let lock = repo_lock(local_repo_path);
        Some(lock.lock_owned().await)
    } else {
        None
    };

    if !blocked_by_main_repo_guard {
        if repo_valid
            && run_git(local_repo_path, &["worktree", "prune", "--expire", "now"])
                .await
                .is_ok()
        {
            report.worktree_pruned = true;
        }

        // Prune empty repo-level parent folder strictly inside FlowBench's managed worktrees root
        if let Some(wt) = worktree_path
            && let (Some(parent), Some(managed_root)) = (wt.parent(), managed_worktrees_root)
            && parent.is_dir()
            && let (Ok(parent_abs), Ok(root_abs)) =
                (fs::canonicalize(parent), fs::canonicalize(managed_root))
            && parent_abs != root_abs
            && parent_abs.starts_with(&root_abs)
            && fs::remove_dir(&parent_abs).is_ok()
        {
            report.empty_worktree_parent_removed = true;
        }
    }

    // 3. Delete local task branch safely (only after worktree removal + prune)
    if let Some(branch) = branch_name.map(str::trim).filter(|s| !s.is_empty()) {
        if branch == default_branch || branch == "HEAD" {
            report.branch_skipped_reason = Some(format!("禁止删除受保护分支 '{branch}'"));
        } else if !repo_valid {
            report.branch_skipped_reason = Some("本地主仓库目录不存在，跳过分支清理".to_string());
        } else {
            let branch_ref = format!("refs/heads/{branch}");
            if let Ok(tip_sha) =
                run_git(local_repo_path, &["rev-parse", "--verify", &branch_ref]).await
            {
                let main_checked_out =
                    run_git(local_repo_path, &["rev-parse", "--abbrev-ref", "HEAD"])
                        .await
                        .unwrap_or_default();
                if main_checked_out == branch {
                    report.branch_skipped_reason =
                        Some(format!("主仓库当前正检出分支 '{branch}'，已跳过删除"));
                } else {
                    // Short-circuit: when force-deleting FlowBench-owned branches (`flowbench/*`)
                    // during work-item deletion, skip expensive `merge-base`/`git cherry` checks.
                    let allow_delete =
                        if !require_merged_into_default && branch.starts_with("flowbench/") {
                            true
                        } else {
                            check_branch_merged_target(
                                local_repo_path,
                                default_branch,
                                branch,
                                &tip_sha,
                            )
                            .await
                            .is_some()
                        };

                    if !allow_delete {
                        report.branch_skipped_reason = Some(format!(
                            "分支 '{branch}' 包含尚未合入 '{default_branch}' 的提交，已保留以防丢失"
                        ));
                    } else {
                        match run_git(local_repo_path, &["branch", "-D", branch]).await {
                            Ok(_) => {
                                report.branch_deleted = true;
                                report.branch_name = Some(branch.to_string());
                            }
                            Err(err) => {
                                report
                                    .warnings
                                    .push(format!("删除本地分支 '{branch}' 失败: {err}"));
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(report)
}

/// Checks out the tip of the default branch without creating a branch, for runs that only read
/// code. Remove it with [`remove_worktree`].
pub async fn create_detached_worktree(
    local_repo_path: &Path,
    default_branch: &str,
    worktree_path: &Path,
) -> Result<()> {
    if let Some(parent) = worktree_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = repo_lock(local_repo_path);
    let _guard = lock.lock().await;
    let mut base = "HEAD".to_string();
    for candidate in [
        format!("refs/heads/{default_branch}"),
        format!("refs/remotes/origin/{default_branch}"),
    ] {
        if git_succeeds(local_repo_path, &["rev-parse", "--verify", &candidate]).await {
            base = candidate;
            break;
        }
    }
    let path = worktree_path.to_string_lossy().to_string();
    run_git(
        local_repo_path,
        &["worktree", "add", "--detach", &path, &base],
    )
    .await?;
    ensure_flowbench_git_exclude(worktree_path).await
}

pub async fn remove_worktree(local_repo_path: &Path, worktree_path: &Path) -> Result<()> {
    if !is_path_targeting_main_repo(local_repo_path, worktree_path) {
        let _ = remove_path_blocking(worktree_path.to_path_buf()).await;
    }
    let lock = repo_lock(local_repo_path);
    let _guard = lock.lock().await;
    if worktree_path.exists() {
        let wt_str = worktree_path.to_string_lossy().to_string();
        let _ = run_git(local_repo_path, &["worktree", "remove", "--force", &wt_str]).await;
    }
    let _ = run_git(local_repo_path, &["worktree", "prune", "--expire", "now"]).await;
    Ok(())
}

/// Reads project convention files (`AGENTS.md`, `CLAUDE.md`) from the worktree root if present.
pub fn read_repo_conventions(worktree_path: &Path) -> String {
    let mut sections = Vec::new();
    for filename in ["AGENTS.md", "CLAUDE.md"] {
        let p = worktree_path.join(filename);
        if let Ok(content) = fs::read_to_string(&p) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                let excerpt: String = trimmed.chars().take(2000).collect();
                sections.push(format!("### {filename}\n{excerpt}"));
            }
        }
    }
    if sections.is_empty() {
        "未发现自定义 AGENTS.md / CLAUDE.md，请遵循仓库既有代码风格与测试规范。".to_string()
    } else {
        sections.join("\n\n")
    }
}

const COMMIT_CONFIG_FILES: &[&str] = &[
    ".commitlintrc",
    ".commitlintrc.json",
    ".commitlintrc.yml",
    ".commitlintrc.yaml",
    ".commitlintrc.js",
    ".commitlintrc.cjs",
    ".commitlintrc.mjs",
    ".commitlintrc.ts",
    "commitlint.config.js",
    "commitlint.config.cjs",
    "commitlint.config.mjs",
    "commitlint.config.ts",
    ".czrc",
    ".cz.json",
    ".cz-config.js",
    ".cz-config.cjs",
    ".gitmessage",
    ".gitmessage.txt",
    ".github/commit_template.txt",
];

const COMMIT_DOC_FILES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "CONTRIBUTING.md",
    ".github/CONTRIBUTING.md",
    "docs/CONTRIBUTING.md",
    "COMMIT_CONVENTION.md",
    "docs/COMMIT_CONVENTION.md",
];

fn truncate_chars_with_ellipsis(text: &str, max_chars: usize) -> String {
    let mut iter = text.chars();
    let collected: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{}\n...(truncated)", collected.trim_end())
    } else {
        collected
    }
}

fn is_commit_heading(heading_text: &str) -> bool {
    let lower = heading_text.to_lowercase();
    if lower.contains("提交规范")
        || lower.contains("提交信息")
        || lower.contains("提交格式")
        || lower.contains("提交约定")
        || lower.contains("提交说明")
        || lower.contains("提交消息")
        || lower.contains("git 提交")
    {
        return true;
    }
    if lower.contains("pre-commit")
        && !lower.contains("commit message")
        && !lower.contains("commit-msg")
    {
        return false;
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| matches!(tok, "commit" | "commits" | "commitlint" | "commitizen"))
}

fn is_commit_rule_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    const PATTERNS: &[&str] = &[
        "commit message",
        "commit messages",
        "commit format",
        "commit style",
        "commit convention",
        "commit conventions",
        "commit prefix",
        "commit subject",
        "commit title",
        "commit header",
        "commit template",
        "commit-msg",
        "conventional commit",
        "commitlint",
        "git commit",
        "commit 规范",
        "commit规范",
        "commit 格式",
        "commit格式",
        "commit 描述",
        "commit描述",
        "commit 信息",
        "commit信息",
        "提交规范",
        "提交信息",
        "提交格式",
        "提交约定",
        "提交说明",
        "提交消息",
    ];
    PATTERNS.iter().any(|p| lower.contains(p))
}

fn parse_markdown_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim();
    if title.is_empty() {
        None
    } else {
        Some((hashes, title))
    }
}

fn is_list_item_line(trimmed: &str) -> bool {
    trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("+ ")
        || {
            let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
            digits > 0
                && (trimmed[digits..].starts_with(". ") || trimmed[digits..].starts_with(") "))
        }
}

/// Extracts commit-convention sections or explicit commit-message rule lines from a Markdown document.
fn extract_commit_sections(markdown: &str, max_chars: usize) -> Option<String> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut section_blocks: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if !in_fence
            && let Some((level, title)) = parse_markdown_heading(lines[i])
            && is_commit_heading(title)
        {
            let start = i;
            i += 1;
            let mut inner_fence = false;
            while i < lines.len() {
                let t = lines[i].trim_start();
                if t.starts_with("```") || t.starts_with("~~~") {
                    inner_fence = !inner_fence;
                    i += 1;
                    continue;
                }
                if !inner_fence
                    && let Some((next_level, _)) = parse_markdown_heading(lines[i])
                    && next_level <= level
                {
                    break;
                }
                i += 1;
            }
            let block = lines[start..i].join("\n").trim().to_string();
            if !block.is_empty() {
                section_blocks.push(block);
            }
            continue;
        }
        i += 1;
    }

    if !section_blocks.is_empty() {
        let joined = section_blocks.join("\n\n");
        return Some(truncate_chars_with_ellipsis(&joined, max_chars));
    }

    // Fallback: extract individual lines/list items that explicitly discuss commit message rules
    let mut rule_blocks: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut idx = 0;
    while idx < lines.len() {
        let trimmed = lines[idx].trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            idx += 1;
            continue;
        }
        if !in_fence && !trimmed.is_empty() && is_commit_rule_line(trimmed) {
            let start = idx;
            let base_indent = lines[idx].len() - trimmed.len();
            let is_list = is_list_item_line(trimmed);
            idx += 1;
            while idx < lines.len() {
                let next_line = lines[idx];
                let next_trimmed = next_line.trim_start();
                if next_trimmed.is_empty()
                    || next_trimmed.starts_with("```")
                    || next_trimmed.starts_with("~~~")
                    || parse_markdown_heading(next_line).is_some()
                {
                    break;
                }
                let next_indent = next_line.len() - next_trimmed.len();
                if is_list {
                    if next_indent <= base_indent {
                        break;
                    }
                } else if is_list_item_line(next_trimmed) {
                    break;
                }
                idx += 1;
            }
            let block = lines[start..idx].join("\n").trim().to_string();
            if !block.is_empty() {
                rule_blocks.push(block);
            }
            continue;
        }
        idx += 1;
    }

    if rule_blocks.is_empty() {
        None
    } else {
        let joined = rule_blocks.join("\n");
        Some(truncate_chars_with_ellipsis(&joined, max_chars))
    }
}

fn extract_package_json_commit_config(content: &str, max_chars: usize) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(content).ok()?;
    let obj = parsed.as_object()?;
    let mut extracted = serde_json::Map::new();
    if let Some(cl) = obj.get("commitlint") {
        extracted.insert("commitlint".to_string(), cl.clone());
    }
    if let Some(cz) = obj.get("config").and_then(|c| c.get("commitizen")) {
        extracted.insert("config.commitizen".to_string(), cz.clone());
    }
    if extracted.is_empty() {
        return None;
    }
    let pretty = serde_json::to_string_pretty(&serde_json::Value::Object(extracted)).ok()?;
    Some(truncate_chars_with_ellipsis(&pretty, max_chars))
}

fn extract_pyproject_commitizen_section(content: &str, max_chars: usize) -> Option<String> {
    let lines: Vec<&str> = content.lines().collect();
    let mut collected: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        if trimmed == "[tool.commitizen]" || trimmed.starts_with("[tool.commitizen.") {
            let start = i;
            i += 1;
            while i < lines.len() {
                let next = lines[i].trim();
                if next.starts_with('[') && !next.starts_with("[tool.commitizen.") {
                    break;
                }
                i += 1;
            }
            let block = lines[start..i].join("\n").trim().to_string();
            if !block.is_empty() {
                collected.push(block);
            }
            continue;
        }
        i += 1;
    }
    if collected.is_empty() {
        None
    } else {
        let joined = collected.join("\n\n");
        Some(truncate_chars_with_ellipsis(&joined, max_chars))
    }
}

/// Detects repository-specific git commit message conventions from config/template files
/// (commitlint, commitizen, `.gitmessage`, local `git config commit.template`, `package.json`,
/// `pyproject.toml`) and commit sections in documentation (`AGENTS.md`, `CLAUDE.md`,
/// `CONTRIBUTING.md`, `COMMIT_CONVENTION.md`).
///
/// Returns an empty string when no explicit repository commit convention is detected so prompts
/// can cleanly fall back to industry-standard Conventional Commits with issue references.
pub async fn read_repo_commit_conventions(worktree_path: &Path) -> String {
    let mut sections: Vec<String> = Vec::new();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let canon_wt = fs::canonicalize(worktree_path).ok();

    // 1. Repository-local git `commit.template` (only if resolved safely inside the worktree)
    if let Ok(tmpl_raw) = run_git(worktree_path, &["config", "--local", "--get", "commit.template"])
        .await
    {
        let tmpl = tmpl_raw.trim();
        if !tmpl.is_empty() {
            let candidate = {
                let p = Path::new(tmpl);
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    worktree_path.join(p)
                }
            };
            if let (Some(wt_canon), Ok(cand_canon)) = (&canon_wt, fs::canonicalize(&candidate))
                && cand_canon.starts_with(wt_canon)
                && cand_canon.is_file()
                && seen_paths.insert(cand_canon.clone())
                && let Ok(content) = fs::read_to_string(&cand_canon)
            {
                let trimmed = content.trim();
                if !trimmed.is_empty() {
                    let rel = cand_canon
                        .strip_prefix(wt_canon)
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|_| tmpl.to_string());
                    let excerpt = truncate_chars_with_ellipsis(trimmed, 1200);
                    sections.push(format!("### git commit.template ({rel})\n{excerpt}"));
                }
            }
        }
    }

    // 2. Dedicated commitlint / commitizen / gitmessage config files
    for rel in COMMIT_CONFIG_FILES {
        let p = worktree_path.join(rel);
        if !p.is_file() {
            continue;
        }
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if !seen_paths.insert(key) {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&p) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                let excerpt = truncate_chars_with_ellipsis(trimmed, 1200);
                sections.push(format!("### {rel}\n{excerpt}"));
            }
        }
    }

    // 3. Embedded commitlint / commitizen config in package.json or pyproject.toml
    let pkg_path = worktree_path.join("package.json");
    if pkg_path.is_file()
        && let Ok(content) = fs::read_to_string(&pkg_path)
        && let Some(excerpt) = extract_package_json_commit_config(&content, 1200)
    {
        sections.push(format!("### package.json (commitlint / commitizen)\n{excerpt}"));
    }

    let pyproject_path = worktree_path.join("pyproject.toml");
    if pyproject_path.is_file()
        && let Ok(content) = fs::read_to_string(&pyproject_path)
        && let Some(excerpt) = extract_pyproject_commitizen_section(&content, 1200)
    {
        sections.push(format!("### pyproject.toml ([tool.commitizen])\n{excerpt}"));
    }

    // 4. Commit convention sections or explicit commit-message rules in repository Markdown docs
    for rel in COMMIT_DOC_FILES {
        let p = worktree_path.join(rel);
        if !p.is_file() {
            continue;
        }
        let key = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if !seen_paths.insert(key) {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&p)
            && let Some(excerpt) = extract_commit_sections(&content, 1500)
        {
            sections.push(format!("### {rel}\n{excerpt}"));
        }
    }

    if sections.is_empty() {
        String::new()
    } else {
        truncate_chars_with_ellipsis(&sections.join("\n\n"), 3500)
    }
}
