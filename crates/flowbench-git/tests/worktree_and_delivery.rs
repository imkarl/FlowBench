use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use flowbench_core::{
    IntegrationStrategy, WorktreeBootstrapConfig, WorktreeSyncMode, WorktreeSyncRule,
};
use flowbench_git::*;
use flowbench_testkit::git::{git_succeeds, run_git, run_git_non_interactive};

async fn setup_bare_and_clone() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("origin.git");
    let work = dir.path().join("repo");
    fs::create_dir_all(&bare).unwrap();

    run_git(&bare, &["init", "--bare", "-b", "main"])
        .await
        .unwrap();
    run_git(
        dir.path(),
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    )
    .await
    .unwrap();
    run_git(&work, &["config", "user.name", "FlowBench Test"])
        .await
        .unwrap();
    run_git(&work, &["config", "user.email", "test@flowbench.local"])
        .await
        .unwrap();

    fs::write(work.join("README.md"), "# Demo\n").unwrap();
    fs::write(work.join("AGENTS.md"), "Always write tests.\n").unwrap();
    run_git(&work, &["add", "."]).await.unwrap();
    run_git(&work, &["commit", "-m", "chore: initial commit"])
        .await
        .unwrap();
    run_git(&work, &["push", "-u", "origin", "main"])
        .await
        .unwrap();

    (dir, bare, work)
}

#[tokio::test]
async fn concurrent_worktrees_exclude_flowbench_and_extract_diff() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    let (r1, r2) = tokio::join!(
        ensure_worktree(
            &local_repo,
            "main",
            &wt_root,
            101,
            "Fix auth race",
            None,
            &bootstrap
        ),
        ensure_worktree(
            &local_repo,
            "main",
            &wt_root,
            102,
            "Add retry policy",
            None,
            &bootstrap
        ),
    );
    let wt1 = r1.unwrap();
    let wt2 = r2.unwrap();

    assert_eq!(wt1.branch_name, "flowbench/issue-101-fix-auth-race");
    assert_eq!(wt2.branch_name, "flowbench/issue-102-add-retry-policy");
    assert_ne!(wt1.worktree_path, wt2.worktree_path);

    // Writing inside .flowbench/ MUST NOT pollute git status
    fs::write(wt1.worktree_path.join(".flowbench/progress.json"), "{}").unwrap();
    let status1 = run_git(&wt1.worktree_path, &["status", "--porcelain"])
        .await
        .unwrap();
    assert!(
        status1.is_empty(),
        "expected clean git status, got: {status1}"
    );

    // Edit and commit inside wt1 only; wt2 remains untouched
    fs::write(wt1.worktree_path.join("README.md"), "# Demo\nFixed #101\n").unwrap();
    run_git(&wt1.worktree_path, &["add", "README.md"])
        .await
        .unwrap();
    run_git(&wt1.worktree_path, &["commit", "-m", "fix: resolve #101"])
        .await
        .unwrap();

    let diff1 = collect_diff(&wt1.worktree_path, Some(&wt1.base_commit_sha))
        .await
        .unwrap();
    assert_eq!(diff1.total_additions, 1);
    assert_eq!(diff1.files.len(), 1);
    assert_eq!(diff1.files[0].path, "README.md");
    assert!(diff1.diff_text.contains("+Fixed #101"));

    let diff2 = collect_diff(&wt2.worktree_path, Some(&wt2.base_commit_sha))
        .await
        .unwrap();
    assert!(diff2.files.is_empty());
    assert!(read_repo_conventions(&wt1.worktree_path).contains("Always write tests."));

    // Problem worktree with same number #101 MUST NOT collide with issue #101
    let wt_problem = ensure_worktree_for_source(
        &local_repo,
        "main",
        &wt_root,
        flowbench_core::SOURCE_KIND_PROBLEM,
        101,
        "Fix login crash",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    assert_eq!(wt_problem.branch_name, "flowbench/problem-101-fix-login-crash");
    assert!(wt_problem.worktree_path.ends_with("problem-101"));
    assert_ne!(wt_problem.worktree_path, wt1.worktree_path);
}

#[tokio::test]
async fn auto_hydrates_gitignored_configs_and_shallow_symlinks_vendor_safely() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");

    fs::write(
        local_repo.join(".gitignore"),
        ".env.local\nCLAUDE.local.md\n.claude/settings.local.json\nVendor/\n.build/\n",
    )
    .unwrap();
    run_git(&local_repo, &["add", ".gitignore"]).await.unwrap();
    run_git(&local_repo, &["commit", "-m", "chore: add gitignore"])
        .await
        .unwrap();
    run_git(&local_repo, &["push", "origin", "main"])
        .await
        .unwrap();

    // Populate ignored local configs & Vendor layout in main repo
    fs::write(local_repo.join(".env.local"), "API_KEY=secret\n").unwrap();
    fs::write(local_repo.join("CLAUDE.local.md"), "Local notes\n").unwrap();
    fs::create_dir_all(local_repo.join(".claude")).unwrap();
    fs::write(
        local_repo.join(".claude/settings.local.json"),
        r#"{"ok":true}"#,
    )
    .unwrap();
    // Unignored untracked file MUST NOT be auto-hydrated (keeps git status clean)
    fs::write(local_repo.join("local.properties"), "sdk.dir=/tmp\n").unwrap();

    fs::create_dir_all(local_repo.join("Vendor/sources/sdk")).unwrap();
    fs::write(local_repo.join("Vendor/sources/sdk/lib.a"), "binary").unwrap();
    fs::create_dir_all(local_repo.join("Vendor/sample-sdk")).unwrap();
    fs::write(
        local_repo.join("Vendor/sample-sdk/sdk.json"),
        r#"{"name":"sample-sdk"}"#,
    )
    .unwrap();
    // Mutable build subdirectory inside Vendor MUST be skipped by shallow_symlink
    fs::create_dir_all(local_repo.join("Vendor/build")).unwrap();
    fs::write(local_repo.join("Vendor/build/temp.o"), "obj").unwrap();
    // Top-level .build MUST NOT be hydrated
    fs::create_dir_all(local_repo.join(".build")).unwrap();
    fs::write(local_repo.join(".build/cache"), "x").unwrap();

    let bootstrap = WorktreeBootstrapConfig::default();
    let wt = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        201,
        "Hydrate vendor",
        None,
        &bootstrap,
    )
    .await
    .unwrap();

    // Local configs hydrated as isolated copies
    assert_eq!(
        fs::read_to_string(wt.worktree_path.join(".env.local")).unwrap(),
        "API_KEY=secret\n"
    );
    assert!(
        !wt.worktree_path
            .join(".env.local")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(wt.worktree_path.join("CLAUDE.local.md")).unwrap(),
        "Local notes\n"
    );
    assert_eq!(
        fs::read_to_string(wt.worktree_path.join(".claude/settings.local.json")).unwrap(),
        r#"{"ok":true}"#
    );
    // Unignored untracked file was NOT copied
    assert!(!wt.worktree_path.join("local.properties").exists());

    // Vendor is a REAL directory with symlinked children, excluding Vendor/build
    let vendor_meta = wt.worktree_path.join("Vendor").symlink_metadata().unwrap();
    assert!(vendor_meta.is_dir());
    assert!(!vendor_meta.file_type().is_symlink());
    assert!(
        wt.worktree_path
            .join("Vendor/sources")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(wt.worktree_path.join("Vendor/sources/sdk/lib.a")).unwrap(),
        "binary"
    );
    assert!(
        wt.worktree_path
            .join("Vendor/sample-sdk/sdk.json")
            .is_file()
    );
    assert!(!wt.worktree_path.join("Vendor/build").exists());
    assert!(!wt.worktree_path.join(".build").exists());

    // Hydrated report summarizes entries
    let summary = format_hydration_summary(&wt.hydrated_entries).unwrap();
    assert!(summary.contains("Vendor (shallow_symlink, 2 项)"));
    assert!(summary.contains(".env.local (copy_cow)"));

    // Worktree git status MUST remain completely clean
    let status = run_git(&wt.worktree_path, &["status", "--porcelain"])
        .await
        .unwrap();
    assert!(status.is_empty(), "expected clean git status, got: {status}");

    // Removing the worktree MUST NOT delete files in the main repo behind symlinks
    remove_worktree(&local_repo, &wt.worktree_path)
        .await
        .unwrap();
    assert!(!wt.worktree_path.exists());
    assert_eq!(
        fs::read_to_string(local_repo.join("Vendor/sources/sdk/lib.a")).unwrap(),
        "binary"
    );
}

#[tokio::test]
async fn respects_worktreeinclude_sync_rule_precedence_and_idempotency() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");

    fs::write(
        local_repo.join(".gitignore"),
        "Vendor/\nsecrets/\n*.local.json\n",
    )
    .unwrap();
    fs::write(
        local_repo.join(".worktreeinclude"),
        "# comment\n*.local.json\nsymlink:secrets/cert.pem\n!Vendor/skipme\n../escape.txt\n.git/config\n",
    )
    .unwrap();
    run_git(&local_repo, &["add", ".gitignore", ".worktreeinclude"])
        .await
        .unwrap();
    run_git(&local_repo, &["commit", "-m", "chore: add worktreeinclude"])
        .await
        .unwrap();
    run_git(&local_repo, &["push", "origin", "main"])
        .await
        .unwrap();

    fs::write(local_repo.join("app.local.json"), r#"{"a":1}"#).unwrap();
    fs::create_dir_all(local_repo.join("secrets")).unwrap();
    fs::write(local_repo.join("secrets/cert.pem"), "CERT").unwrap();
    fs::create_dir_all(local_repo.join("Vendor/runtime")).unwrap();
    fs::write(local_repo.join("Vendor/runtime/bin"), "runtime-v1").unwrap();
    fs::create_dir_all(local_repo.join("Vendor/sources")).unwrap();
    fs::write(local_repo.join("Vendor/sources/s"), "sdk").unwrap();
    fs::create_dir_all(local_repo.join("Vendor/skipme")).unwrap();
    fs::write(local_repo.join("Vendor/skipme/x"), "skip").unwrap();

    // Explicit sync_rule isolates Vendor/runtime with copy_cow while auto_hydrate shallow_symlinks rest of Vendor
    let bootstrap = WorktreeBootstrapConfig {
        auto_hydrate: true,
        respect_worktreeinclude: true,
        sync_rules: vec![WorktreeSyncRule {
            path: "Vendor/runtime".to_string(),
            mode: WorktreeSyncMode::CopyCow,
        }],
        exclude_names: vec![],
    };

    let wt = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        202,
        "Test precedence",
        None,
        &bootstrap,
    )
    .await
    .unwrap();

    // Glob in .worktreeinclude hydrated app.local.json
    assert_eq!(
        fs::read_to_string(wt.worktree_path.join("app.local.json")).unwrap(),
        r#"{"a":1}"#
    );
    // symlink: prefix in .worktreeinclude created symlink
    assert!(
        wt.worktree_path
            .join("secrets/cert.pem")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // Vendor/runtime was isolated via copy_cow (NOT a symlink), while Vendor/sources IS a symlink
    assert!(
        !wt.worktree_path
            .join("Vendor/runtime")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        wt.worktree_path
            .join("Vendor/sources")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // !Vendor/skipme excluded Vendor/skipme
    assert!(!wt.worktree_path.join("Vendor/skipme").exists());

    // Mutating copied Vendor/runtime/bin in worktree does NOT affect main repo
    fs::write(wt.worktree_path.join("Vendor/runtime/bin"), "runtime-v2").unwrap();
    assert_eq!(
        fs::read_to_string(local_repo.join("Vendor/runtime/bin")).unwrap(),
        "runtime-v1"
    );

    // Re-running hydration on reused worktree is idempotent and does NOT overwrite worktree edits
    let second = hydrate_worktree(&local_repo, &wt.worktree_path, &bootstrap)
        .await
        .unwrap();
    assert!(second.is_empty());
    assert_eq!(
        fs::read_to_string(wt.worktree_path.join("Vendor/runtime/bin")).unwrap(),
        "runtime-v2"
    );
}

#[tokio::test]
async fn post_worktree_create_hook_receives_env_vars_and_reports_stderr_on_failure() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    let wt = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        301,
        "Hook env test",
        Some(
            "printf '%s|%s|%s|%s|%s' \"$FLOWBENCH_MAIN_REPO_PATH\" \"$FLOWBENCH_WORKTREE_PATH\" \"$FLOWBENCH_BRANCH_NAME\" \"$FLOWBENCH_DEFAULT_BRANCH\" \"$FLOWBENCH_ITEM_NUMBER\" > .flowbench/hook.out",
        ),
        &bootstrap,
    )
    .await
    .unwrap();

    let hook_out = fs::read_to_string(wt.worktree_path.join(".flowbench/hook.out")).unwrap();
    let parts: Vec<&str> = hook_out.split('|').collect();
    assert_eq!(parts.len(), 5);
    assert_eq!(
        PathBuf::from(parts[0]),
        fs::canonicalize(&local_repo).unwrap()
    );
    assert_eq!(
        PathBuf::from(parts[1]),
        fs::canonicalize(&wt.worktree_path).unwrap()
    );
    assert_eq!(parts[2], "flowbench/issue-301-hook-env-test");
    assert_eq!(parts[3], "main");
    assert_eq!(parts[4], "301");

    // Failing hook surfaces stderr excerpt
    let err = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        302,
        "Hook fail test",
        Some("echo 'missing toolchain xyz' >&2; exit 42"),
        &bootstrap,
    )
    .await
    .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("42"), "unexpected err: {msg}");
    assert!(msg.contains("missing toolchain xyz"), "unexpected err: {msg}");
}

#[tokio::test]
async fn shallow_symlink_preserves_tracked_files_and_auto_hydrate_can_be_disabled() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");

    fs::write(
        local_repo.join(".gitignore"),
        "Vendor/*\n!Vendor/README.md\n.env.local\n",
    )
    .unwrap();
    fs::create_dir_all(local_repo.join("Vendor")).unwrap();
    fs::write(local_repo.join("Vendor/README.md"), "Tracked vendor docs\n").unwrap();
    run_git(&local_repo, &["add", ".gitignore", "Vendor/README.md"])
        .await
        .unwrap();
    run_git(&local_repo, &["commit", "-m", "chore: track Vendor/README.md"])
        .await
        .unwrap();
    run_git(&local_repo, &["push", "origin", "main"])
        .await
        .unwrap();

    fs::create_dir_all(local_repo.join("Vendor/sdk")).unwrap();
    fs::write(local_repo.join("Vendor/sdk/header.h"), "// hdr").unwrap();
    fs::write(local_repo.join(".env.local"), "TOKEN=abc\n").unwrap();

    // With auto_hydrate enabled: tracked Vendor/README.md is preserved, ignored Vendor/sdk is linked
    let wt1 = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        401,
        "Mixed vendor",
        None,
        &WorktreeBootstrapConfig::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        fs::read_to_string(wt1.worktree_path.join("Vendor/README.md")).unwrap(),
        "Tracked vendor docs\n"
    );
    assert!(
        !wt1.worktree_path
            .join("Vendor/README.md")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        wt1.worktree_path
            .join("Vendor/sdk")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let status = run_git(&wt1.worktree_path, &["status", "--porcelain"])
        .await
        .unwrap();
    assert!(status.is_empty(), "expected clean git status, got: {status}");

    // With auto_hydrate disabled: neither Vendor/sdk nor .env.local is hydrated
    let disabled = WorktreeBootstrapConfig {
        auto_hydrate: false,
        respect_worktreeinclude: false,
        sync_rules: vec![],
        exclude_names: vec![],
    };
    let wt2 = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        402,
        "Disabled hydrate",
        None,
        &disabled,
    )
    .await
    .unwrap();
    assert!(!wt2.worktree_path.join("Vendor/sdk").exists());
    assert!(!wt2.worktree_path.join(".env.local").exists());
    assert!(wt2.hydrated_entries.is_empty());
}

#[tokio::test]
async fn rebase_conflict_resolve_and_safe_land_respects_dirty_main_and_push_flag() {
    let (dir, bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    // Create worktree for issue #501 and commit a change to README.md
    let wt = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        501,
        "Rebase test",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    fs::write(wt.worktree_path.join("README.md"), "# Demo\nFrom issue 501\n").unwrap();
    run_git(&wt.worktree_path, &["add", "README.md"])
        .await
        .unwrap();
    run_git(&wt.worktree_path, &["commit", "-m", "fix: issue 501"])
        .await
        .unwrap();

    // Advance main on a conflicting line AND push to origin
    fs::write(local_repo.join("README.md"), "# Demo\nFrom upstream main\n").unwrap();
    run_git(&local_repo, &["add", "README.md"]).await.unwrap();
    run_git(&local_repo, &["commit", "-m", "feat: upstream main change"])
        .await
        .unwrap();
    run_git(&local_repo, &["push", "origin", "main"])
        .await
        .unwrap();

    // Rebase detects conflict and keeps worktree in rebase state for Agent resolution
    let prep = prepare_worktree_integration(
        &local_repo,
        &wt.worktree_path,
        "main",
        IntegrationStrategy::Rebase,
        false,
        true,
    )
    .await
    .unwrap();
    assert!(prep.had_conflicts);
    assert_eq!(prep.conflict_files, vec!["README.md".to_string()]);
    assert!(is_rebase_in_progress(&wt.worktree_path).await);
    // Programmatic readiness guard MUST reject landing while rebase is unresolved
    assert!(
        verify_worktree_ready_to_land(&wt.worktree_path, &prep.target_base_sha)
            .await
            .is_err()
    );

    // Simulate Agent resolving the conflict and continuing rebase
    fs::write(
        wt.worktree_path.join("README.md"),
        "# Demo\nFrom upstream main\nFrom issue 501\n",
    )
    .unwrap();
    run_git(&wt.worktree_path, &["add", "README.md"])
        .await
        .unwrap();
    let cont = run_git_non_interactive(&wt.worktree_path, &["rebase", "--continue"])
        .await
        .unwrap();
    assert!(cont.status.success());

    let verified_sha =
        verify_worktree_ready_to_land(&wt.worktree_path, &prep.target_base_sha)
            .await
            .unwrap();

    // Conflicting overlapping dirty edit on README.md MUST block landing cleanly without
    // losing user's edits (and MUST NOT mention unrelated dirty AGENTS.md).
    fs::write(local_repo.join("AGENTS.md"), "Uncommitted unrelated edit\n").unwrap();
    fs::write(
        local_repo.join("README.md"),
        "# Demo\nConflicting local edit on same line\n",
    )
    .unwrap();
    let dirty_res = land_worktree_to_default_branch(
        &local_repo,
        &wt.worktree_path,
        "main",
        &verified_sha,
        false,
    )
    .await
    .unwrap();
    match dirty_res {
        LandOutcome::MainRepoDirty { dirty_summary } => {
            assert!(dirty_summary.contains("README.md"), "{dirty_summary}");
            assert!(!dirty_summary.contains("AGENTS.md"), "{dirty_summary}");
        }
        other => panic!("expected MainRepoDirty, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(local_repo.join("README.md")).unwrap(),
        "# Demo\nConflicting local edit on same line\n"
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("AGENTS.md")).unwrap(),
        "Uncommitted unrelated edit\n"
    );

    // Clearing ONLY the conflicting README.md while keeping unrelated AGENTS.md dirty ->
    // Tier 1 native fast-forward lands locally WITHOUT pushing to bare origin AND preserves
    // unrelated AGENTS.md byte-for-byte untouched!
    run_git(&local_repo, &["checkout", "--", "README.md"])
        .await
        .unwrap();
    let landed_local = land_worktree_to_default_branch(
        &local_repo,
        &wt.worktree_path,
        "main",
        &verified_sha,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        landed_local,
        LandOutcome::Landed {
            landed_sha: verified_sha.clone(),
            pushed: false,
            auto_merged_files: vec![],
        }
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("AGENTS.md")).unwrap(),
        "Uncommitted unrelated edit\n"
    );
    assert_eq!(
        run_git(&local_repo, &["rev-parse", "main"]).await.unwrap(),
        verified_sha
    );
    // Bare origin MUST NOT have been pushed yet!
    assert_ne!(
        run_git(&bare, &["rev-parse", "main"]).await.unwrap(),
        verified_sha
    );

    // Explicit opt-in push pushes main to origin
    push_default_branch_only(&local_repo, "main").await.unwrap();
    assert_eq!(
        run_git(&bare, &["rev-parse", "main"]).await.unwrap(),
        verified_sha
    );
}

#[tokio::test]
async fn merge_integration_and_land_when_main_repo_is_on_other_branch() {
    let (dir, bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    let wt = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        502,
        "Merge test",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    fs::write(wt.worktree_path.join("feature.txt"), "hello\n").unwrap();
    run_git(&wt.worktree_path, &["add", "feature.txt"])
        .await
        .unwrap();
    run_git(&wt.worktree_path, &["commit", "-m", "feat: add feature"])
        .await
        .unwrap();

    // Advance main on an unrelated file and switch main repo to another branch
    fs::write(local_repo.join("upstream.txt"), "upstream\n").unwrap();
    run_git(&local_repo, &["add", "upstream.txt"]).await.unwrap();
    run_git(&local_repo, &["commit", "-m", "chore: upstream file"])
        .await
        .unwrap();
    run_git(&local_repo, &["push", "origin", "main"])
        .await
        .unwrap();
    run_git(&local_repo, &["checkout", "-b", "user-wip"])
        .await
        .unwrap();
    fs::write(local_repo.join("README.md"), "User WIP on another branch\n").unwrap();

    let prep = prepare_worktree_integration(
        &local_repo,
        &wt.worktree_path,
        "main",
        IntegrationStrategy::Merge,
        true,
        true,
    )
    .await
    .unwrap();
    assert!(!prep.had_conflicts);

    let verified_sha =
        verify_worktree_ready_to_land(&wt.worktree_path, &prep.target_base_sha)
            .await
            .unwrap();

    // Landing while main repo is on `user-wip` with uncommitted changes MUST succeed and
    // update local `main` + `origin/main` without touching `user-wip`!
    let landed = land_worktree_to_default_branch(
        &local_repo,
        &wt.worktree_path,
        "main",
        &verified_sha,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        landed,
        LandOutcome::Landed {
            landed_sha: verified_sha.clone(),
            pushed: true,
            auto_merged_files: vec![],
        }
    );
    assert_eq!(
        run_git(&local_repo, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap(),
        "user-wip"
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("README.md")).unwrap(),
        "User WIP on another branch\n"
    );
    assert_eq!(
        run_git(&local_repo, &["rev-parse", "refs/heads/main"])
            .await
            .unwrap(),
        verified_sha
    );
    assert_eq!(
        run_git(&bare, &["rev-parse", "main"]).await.unwrap(),
        verified_sha
    );

    // Cleanup after landing while main repo is on `user-wip`: MUST remove worktree, prune
    // .git/worktrees, remove empty managed repo dir, and delete the merged branch cleanly!
    let managed_root = dir.path().join("managed-wt-root");
    let repo_wt_parent = managed_root.join("octocat-demo");
    let wt2 = ensure_worktree(
        &local_repo,
        "main",
        &repo_wt_parent,
        503,
        "Cleanup test",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    fs::write(wt2.worktree_path.join("cleanup.txt"), "ok\n").unwrap();
    run_git(&wt2.worktree_path, &["add", "cleanup.txt"])
        .await
        .unwrap();
    run_git(&wt2.worktree_path, &["commit", "-m", "feat: cleanup test"])
        .await
        .unwrap();
    let wt2_sha = head_commit_sha(&wt2.worktree_path).await.unwrap();
    let landed2 = land_worktree_to_default_branch(
        &local_repo,
        &wt2.worktree_path,
        "main",
        &wt2_sha,
        false,
    )
    .await
    .unwrap();
    assert!(matches!(landed2, LandOutcome::Landed { pushed: false, .. }));

    let report = cleanup_worktree_and_branch(
        &local_repo,
        "main",
        Some(&wt2.worktree_path),
        Some(&wt2.branch_name),
        Some(&managed_root),
        true,
    )
    .await
    .unwrap();
    assert!(report.worktree_removed);
    assert!(report.worktree_pruned);
    assert!(report.empty_worktree_parent_removed);
    assert!(report.branch_deleted);
    assert_eq!(report.branch_name.as_deref(), Some(wt2.branch_name.as_str()));
    assert!(!wt2.worktree_path.exists());
    assert!(!repo_wt_parent.exists());
    assert!(managed_root.exists());
    assert!(
        !git_succeeds(
            &local_repo,
            &[
                "show-ref",
                "--verify",
                &format!("refs/heads/{}", wt2.branch_name)
            ]
        )
        .await
    );
    // Main repo remains undisturbed on user-wip with user's uncommitted edit intact
    assert_eq!(
        run_git(&local_repo, &["rev-parse", "--abbrev-ref", "HEAD"])
            .await
            .unwrap(),
        "user-wip"
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("README.md")).unwrap(),
        "User WIP on another branch\n"
    );
}

#[tokio::test]
async fn cleanup_guards_unmerged_branches_and_external_merge_detection_is_accurate() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    // 1. Fresh worktree with zero commits MUST NOT be detected as externally merged
    let wt_fresh = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        601,
        "Fresh zero commits",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    assert_eq!(
        check_branch_merged_into_default(
            &local_repo,
            "main",
            Some(&wt_fresh.worktree_path),
            Some(&wt_fresh.branch_name),
            Some(&wt_fresh.base_commit_sha),
            Some(&wt_fresh.head_commit_sha),
        )
        .await
        .unwrap(),
        ExternalMergeCheck::NotMerged
    );

    // 2. Worktree with an unmerged commit MUST NOT be detected as merged and MUST NOT have its branch deleted
    fs::write(wt_fresh.worktree_path.join("unmerged.txt"), "wip\n").unwrap();
    run_git(&wt_fresh.worktree_path, &["add", "unmerged.txt"])
        .await
        .unwrap();
    run_git(&wt_fresh.worktree_path, &["commit", "-m", "feat: unmerged"])
        .await
        .unwrap();
    let unmerged_head = head_commit_sha(&wt_fresh.worktree_path).await.unwrap();
    assert_eq!(
        check_branch_merged_into_default(
            &local_repo,
            "main",
            Some(&wt_fresh.worktree_path),
            Some(&wt_fresh.branch_name),
            Some(&wt_fresh.base_commit_sha),
            Some(&unmerged_head),
        )
        .await
        .unwrap(),
        ExternalMergeCheck::NotMerged
    );
    let skip_report = cleanup_worktree_and_branch(
        &local_repo,
        "main",
        None,
        Some(&wt_fresh.branch_name),
        None,
        true,
    )
    .await
    .unwrap();
    assert!(!skip_report.branch_deleted);
    assert!(skip_report.branch_skipped_reason.is_some());

    // 3. Manually merge the branch into main in terminal -> dirty worktree MUST block detection first
    run_git(
        &local_repo,
        &["merge", "--no-ff", "--no-edit", &wt_fresh.branch_name],
    )
    .await
    .unwrap();
    fs::write(wt_fresh.worktree_path.join("dirty.txt"), "unsaved\n").unwrap();
    assert_eq!(
        check_branch_merged_into_default(
            &local_repo,
            "main",
            Some(&wt_fresh.worktree_path),
            Some(&wt_fresh.branch_name),
            Some(&wt_fresh.base_commit_sha),
            Some(&unmerged_head),
        )
        .await
        .unwrap(),
        ExternalMergeCheck::WorktreeHasUncommittedChanges
    );

    // Clean dirty file -> ExternalMergeCheck detects MergedIntoDefault!
    fs::remove_file(wt_fresh.worktree_path.join("dirty.txt")).unwrap();
    let detected = check_branch_merged_into_default(
        &local_repo,
        "main",
        Some(&wt_fresh.worktree_path),
        Some(&wt_fresh.branch_name),
        Some(&wt_fresh.base_commit_sha),
        Some(&unmerged_head),
    )
    .await
    .unwrap();
    assert_eq!(
        detected,
        ExternalMergeCheck::MergedIntoDefault {
            target_ref: "main".to_string(),
            branch_tip_sha: unmerged_head.clone(),
        }
    );

    // Commit-range diff works directly from main repo even after worktree is removed
    let cleaned = cleanup_worktree_and_branch(
        &local_repo,
        "main",
        Some(&wt_fresh.worktree_path),
        Some(&wt_fresh.branch_name),
        None,
        true,
    )
    .await
    .unwrap();
    assert!(cleaned.worktree_removed);
    assert!(cleaned.branch_deleted);

    let range_diff = collect_commit_range_diff(
        &local_repo,
        &wt_fresh.base_commit_sha,
        &unmerged_head,
        "main",
    )
    .await
    .unwrap();
    assert_eq!(range_diff.total_additions, 1);
    assert!(range_diff.diff_text.contains("+wip"));

    // Even after worktree & local branch deletion, pushing the landed commit SHA directly
    // to a remote PR branch succeeds without recreating any local branch or touching main!
    assert!(!is_commit_on_remote_default_branch(&local_repo, "main", &unmerged_head).await);
    push_commit_to_remote_branch(&local_repo, &unmerged_head, &wt_fresh.branch_name)
        .await
        .unwrap();
    assert_eq!(
        run_git(
            &_bare,
            &[
                "rev-parse",
                &format!("refs/heads/{}", wt_fresh.branch_name)
            ]
        )
        .await
        .unwrap(),
        unmerged_head
    );
}

#[tokio::test]
async fn three_tier_landing_handles_disjoint_dirty_nonconflicting_overlap_and_real_conflicts() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    // Seed multi-line files for realistic non-conflicting and conflicting 3-way merges
    let base_lines: Vec<String> = (1..=20).map(|i| format!("line {i}\n")).collect();
    fs::write(local_repo.join("shared.txt"), base_lines.join("")).unwrap();
    fs::write(local_repo.join("unrelated_mm.txt"), "u1\n").unwrap();
    fs::write(local_repo.join("unrelated_staged.txt"), "s1\n").unwrap();
    run_git(&local_repo, &["add", "."]).await.unwrap();
    run_git(&local_repo, &["commit", "-m", "chore: seed multi-line files"])
        .await
        .unwrap();
    run_git(&local_repo, &["push", "origin", "main"])
        .await
        .unwrap();

    // --- Tier 1: Disjoint dirty files (MM + staged + untracked) land natively with zero stash ---
    let wt1 = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        601,
        "Tier 1 disjoint dirty",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    fs::write(wt1.worktree_path.join("incoming_1.txt"), "from 601\n").unwrap();
    run_git(&wt1.worktree_path, &["add", "incoming_1.txt"])
        .await
        .unwrap();
    run_git(&wt1.worktree_path, &["commit", "-m", "feat: add incoming_1"])
        .await
        .unwrap();
    let sha1 = head_commit_sha(&wt1.worktree_path).await.unwrap();

    // Dirty unrelated files in main repo: MM, staged-only, and untracked
    fs::write(local_repo.join("unrelated_mm.txt"), "u-staged\n").unwrap();
    run_git(&local_repo, &["add", "unrelated_mm.txt"])
        .await
        .unwrap();
    fs::write(local_repo.join("unrelated_mm.txt"), "u-unstaged\n").unwrap();
    fs::write(local_repo.join("unrelated_staged.txt"), "s-staged\n").unwrap();
    run_git(&local_repo, &["add", "unrelated_staged.txt"])
        .await
        .unwrap();
    fs::write(local_repo.join("local_notes.txt"), "untracked\n").unwrap();

    let out1 = land_worktree_to_default_branch(&local_repo, &wt1.worktree_path, "main", &sha1, false)
        .await
        .unwrap();
    assert_eq!(
        out1,
        LandOutcome::Landed {
            landed_sha: sha1.clone(),
            pushed: false,
            auto_merged_files: vec![],
        }
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("incoming_1.txt")).unwrap(),
        "from 601\n"
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("unrelated_mm.txt")).unwrap(),
        "u-unstaged\n"
    );
    assert_eq!(
        run_git(&local_repo, &["show", ":unrelated_mm.txt"])
            .await
            .unwrap(),
        "u-staged"
    );
    assert_eq!(
        run_git(&local_repo, &["show", ":unrelated_staged.txt"])
            .await
            .unwrap(),
        "s-staged"
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("local_notes.txt")).unwrap(),
        "untracked\n"
    );
    assert!(
        run_git(&local_repo, &["stash", "list"])
            .await
            .unwrap()
            .is_empty()
    );

    // --- Tier 2: Overlapping text file with non-conflicting MM edits alongside unrelated MM ---
    let wt2 = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        602,
        "Tier 2 non-conflicting overlap",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    let mut wt2_lines = base_lines.clone();
    wt2_lines[1] = "line 2 incoming from 602\n".to_string();
    fs::write(wt2.worktree_path.join("shared.txt"), wt2_lines.join("")).unwrap();
    run_git(&wt2.worktree_path, &["add", "shared.txt"])
        .await
        .unwrap();
    run_git(&wt2.worktree_path, &["commit", "-m", "fix: edit line 2"])
        .await
        .unwrap();
    let sha2 = head_commit_sha(&wt2.worktree_path).await.unwrap();

    // Main repo edits line 11 (staged) and line 19 (unstaged) of shared.txt (MM)
    let mut local_idx_lines = base_lines.clone();
    local_idx_lines[10] = "line 11 staged locally\n".to_string();
    fs::write(local_repo.join("shared.txt"), local_idx_lines.join("")).unwrap();
    run_git(&local_repo, &["add", "shared.txt"]).await.unwrap();
    let mut local_wt_lines = local_idx_lines.clone();
    local_wt_lines[18] = "line 19 unstaged locally\n".to_string();
    fs::write(local_repo.join("shared.txt"), local_wt_lines.join("")).unwrap();

    let out2 = land_worktree_to_default_branch(&local_repo, &wt2.worktree_path, "main", &sha2, false)
        .await
        .unwrap();
    assert_eq!(
        out2,
        LandOutcome::Landed {
            landed_sha: sha2.clone(),
            pushed: false,
            auto_merged_files: vec!["shared.txt".to_string()],
        }
    );
    let merged_shared_wt = fs::read_to_string(local_repo.join("shared.txt")).unwrap();
    assert!(merged_shared_wt.contains("line 2 incoming from 602"));
    assert!(merged_shared_wt.contains("line 11 staged locally"));
    assert!(merged_shared_wt.contains("line 19 unstaged locally"));
    let merged_shared_idx = run_git(&local_repo, &["show", ":shared.txt"]).await.unwrap();
    assert!(merged_shared_idx.contains("line 2 incoming from 602"));
    assert!(merged_shared_idx.contains("line 11 staged locally"));
    assert!(!merged_shared_idx.contains("line 19 unstaged locally"));
    // Unrelated MM & staged files must remain completely untouched
    assert_eq!(
        fs::read_to_string(local_repo.join("unrelated_mm.txt")).unwrap(),
        "u-unstaged\n"
    );
    assert_eq!(
        run_git(&local_repo, &["show", ":unrelated_mm.txt"])
            .await
            .unwrap(),
        "u-staged"
    );
    assert!(
        run_git(&local_repo, &["stash", "list"])
            .await
            .unwrap()
            .is_empty()
    );

    // --- Tier 3a: Real line-level conflict blocks cleanly with ZERO disk mutations ---
    let wt3 = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        603,
        "Tier 3 real line conflict",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    let mut wt3_lines = wt2_lines.clone();
    wt3_lines[10] = "line 11 incoming CONFLICT\n".to_string();
    fs::write(wt3.worktree_path.join("shared.txt"), wt3_lines.join("")).unwrap();
    run_git(&wt3.worktree_path, &["add", "shared.txt"])
        .await
        .unwrap();
    run_git(&wt3.worktree_path, &["commit", "-m", "fix: edit line 11"])
        .await
        .unwrap();
    let sha3 = head_commit_sha(&wt3.worktree_path).await.unwrap();

    let shared_before_t3 = fs::read_to_string(local_repo.join("shared.txt")).unwrap();
    let out3 = land_worktree_to_default_branch(&local_repo, &wt3.worktree_path, "main", &sha3, false)
        .await
        .unwrap();
    match out3 {
        LandOutcome::MainRepoDirty { dirty_summary } => {
            assert!(dirty_summary.contains("shared.txt"), "{dirty_summary}");
            assert!(!dirty_summary.contains("unrelated_mm.txt"), "{dirty_summary}");
        }
        other => panic!("expected MainRepoDirty on line conflict, got {other:?}"),
    }
    assert_eq!(
        run_git(&local_repo, &["rev-parse", "main"]).await.unwrap(),
        sha2
    );
    assert_eq!(
        fs::read_to_string(local_repo.join("shared.txt")).unwrap(),
        shared_before_t3
    );
    assert!(
        !fs::read_to_string(local_repo.join("shared.txt"))
            .unwrap()
            .contains("<<<<<<<")
    );

    // --- Tier 3b: Untracked file collision with incoming added file blocks cleanly ---
    let wt4 = ensure_worktree(
        &local_repo,
        "main",
        &wt_root,
        604,
        "Tier 3 untracked collision",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    fs::write(wt4.worktree_path.join("collide.txt"), "from 604\n").unwrap();
    run_git(&wt4.worktree_path, &["add", "collide.txt"])
        .await
        .unwrap();
    run_git(&wt4.worktree_path, &["commit", "-m", "feat: add collide.txt"])
        .await
        .unwrap();
    let sha4 = head_commit_sha(&wt4.worktree_path).await.unwrap();

    fs::write(local_repo.join("collide.txt"), "local untracked\n").unwrap();
    let out4 = land_worktree_to_default_branch(&local_repo, &wt4.worktree_path, "main", &sha4, false)
        .await
        .unwrap();
    match out4 {
        LandOutcome::MainRepoDirty { dirty_summary } => {
            assert!(dirty_summary.contains("collide.txt"), "{dirty_summary}");
        }
        other => panic!("expected MainRepoDirty on untracked collision, got {other:?}"),
    }
    assert_eq!(
        fs::read_to_string(local_repo.join("collide.txt")).unwrap(),
        "local untracked\n"
    );
    fs::remove_file(local_repo.join("collide.txt")).unwrap();

    // --- Tier 3c: Main repo in-progress git operation blocks immediately ---
    let cherry_pick_head = local_repo.join(".git").join("CHERRY_PICK_HEAD");
    fs::write(&cherry_pick_head, format!("{sha2}\n")).unwrap();
    let out5 = land_worktree_to_default_branch(&local_repo, &wt4.worktree_path, "main", &sha4, false)
        .await
        .unwrap();
    fs::remove_file(&cherry_pick_head).unwrap();
    match out5 {
        LandOutcome::MainRepoDirty { dirty_summary } => {
            assert!(dirty_summary.contains("cherry-pick"), "{dirty_summary}");
        }
        other => panic!("expected MainRepoDirty during cherry-pick, got {other:?}"),
    }
    assert_eq!(
        run_git(&local_repo, &["rev-parse", "main"]).await.unwrap(),
        sha2
    );
}

#[tokio::test]
async fn read_repo_commit_conventions_detects_configs_docs_and_ignores_generic_text() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    run_git(&repo, &["init", "-b", "main"]).await.unwrap();

    // 1. Generic AGENTS.md without commit-message rules MUST return empty string
    fs::write(
        repo.join("AGENTS.md"),
        "# Guidelines\n\n## Our Commitment\nAlways write tests.\nRun cargo test before committing.\n",
    )
    .unwrap();
    assert_eq!(read_repo_commit_conventions(&repo).await, "");

    // 2. Commit section placed deep past 2000 chars in AGENTS.md MUST still be extracted
    let padding = "a".repeat(2500);
    fs::write(
        repo.join("AGENTS.md"),
        format!(
            "# Guidelines\n{padding}\n\n## Git Commits\n- Use single-line Chinese subject with [修复]/[新增] prefix.\n- Do not include issue numbers.\n\n## Other\nUnrelated tail.\n"
        ),
    )
    .unwrap();
    let from_agents = read_repo_commit_conventions(&repo).await;
    assert!(from_agents.contains("### AGENTS.md"), "{from_agents}");
    assert!(from_agents.contains("## Git Commits"), "{from_agents}");
    assert!(
        from_agents.contains("[修复]/[新增]"),
        "{from_agents}"
    );
    assert!(!from_agents.contains("Unrelated tail"), "{from_agents}");

    // 3. Dedicated commitlint config, package.json commitlint, and local git commit.template
    fs::remove_file(repo.join("AGENTS.md")).unwrap();
    fs::write(
        repo.join(".commitlintrc.json"),
        r#"{"extends": ["@commitlint/config-conventional"]}"#,
    )
    .unwrap();
    fs::write(
        repo.join("package.json"),
        r#"{"name":"demo","commitlint":{"rules":{"subject-max-length":[2,"always",72]}}}"#,
    )
    .unwrap();
    fs::create_dir_all(repo.join(".github")).unwrap();
    fs::write(
        repo.join(".github/CONTRIBUTING.md"),
        "# Contributing\n\n## 提交规范\n使用 `feat(模块): 描述` 格式。\n",
    )
    .unwrap();
    fs::write(repo.join("custom-template.txt"), "# <type>: <summary>\n").unwrap();
    run_git(
        &repo,
        &["config", "--local", "commit.template", "custom-template.txt"],
    )
    .await
    .unwrap();

    let detected = read_repo_commit_conventions(&repo).await;
    assert!(
        detected.contains("git commit.template (custom-template.txt)"),
        "{detected}"
    );
    assert!(detected.contains("### .commitlintrc.json"), "{detected}");
    assert!(
        detected.contains("### package.json (commitlint / commitizen)"),
        "{detected}"
    );
    assert!(
        detected.contains("### .github/CONTRIBUTING.md"),
        "{detected}"
    );
    assert!(detected.contains("feat(模块): 描述"), "{detected}");

    // 4. Inline commit-message rule without a dedicated heading is extracted via fallback
    let dir2 = tempfile::tempdir().unwrap();
    let repo2 = dir2.path().join("repo2");
    fs::create_dir_all(&repo2).unwrap();
    fs::write(
        repo2.join("CLAUDE.md"),
        "# Rules\n- Keep functions small.\n- Commit message must start with Jira ID like PROJ-123.\n  Include module name.\n- Run tests.\n",
    )
    .unwrap();
    let inline = read_repo_commit_conventions(&repo2).await;
    assert!(inline.contains("### CLAUDE.md"), "{inline}");
    assert!(inline.contains("PROJ-123"), "{inline}");
    assert!(inline.contains("Include module name."), "{inline}");
    assert!(!inline.contains("Keep functions small"), "{inline}");
}

#[tokio::test]
async fn cleanup_does_not_block_on_slow_ensure_worktree_hook_and_force_deletes_flowbench_branch() {
    let (dir, _bare, local_repo) = setup_bare_and_clone().await;
    let managed_root = dir.path().join("managed-worktrees");
    let repo_wt_parent = managed_root.join("owner-demo");
    let bootstrap = WorktreeBootstrapConfig::default();

    // Create worktree #701 with an unmerged commit on a `flowbench/*` branch
    let wt_to_delete = ensure_worktree(
        &local_repo,
        "main",
        &repo_wt_parent,
        701,
        "Delete while preparing another",
        None,
        &bootstrap,
    )
    .await
    .unwrap();
    fs::write(wt_to_delete.worktree_path.join("wip.txt"), "unmerged\n").unwrap();
    run_git(&wt_to_delete.worktree_path, &["add", "wip.txt"])
        .await
        .unwrap();
    run_git(&wt_to_delete.worktree_path, &["commit", "-m", "wip"])
        .await
        .unwrap();

    // Start creating worktree #702 with a slow `post_create_hook` that writes a marker file
    // once entered, proving `ensure_worktree` has already released `repo_lock`.
    let hook_started = dir.path().join("hook-started");
    let hook_script = format!(
        "touch '{}' && sleep 1.2",
        hook_started.to_string_lossy()
    );
    let local_repo_bg = local_repo.clone();
    let repo_wt_parent_bg = repo_wt_parent.clone();
    let bootstrap_bg = bootstrap.clone();
    let ensure_handle = tokio::spawn(async move {
        ensure_worktree(
            &local_repo_bg,
            "main",
            &repo_wt_parent_bg,
            702,
            "Slow hook worktree",
            Some(&hook_script),
            &bootstrap_bg,
        )
        .await
    });

    // Wait until #702 enters post_create_hook
    let wait_start = tokio::time::Instant::now();
    while !hook_started.exists() {
        assert!(
            wait_start.elapsed() < Duration::from_secs(10),
            "post_create_hook never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Cleanup #701 MUST complete promptly while #702's post_create_hook is still sleeping!
    let cleanup_start = tokio::time::Instant::now();
    let report = cleanup_worktree_and_branch(
        &local_repo,
        "main",
        Some(&wt_to_delete.worktree_path),
        Some(&wt_to_delete.branch_name),
        Some(&managed_root),
        false,
    )
    .await
    .unwrap();
    let cleanup_elapsed = cleanup_start.elapsed();

    assert!(
        cleanup_elapsed < Duration::from_millis(900),
        "cleanup blocked behind ensure_worktree post_create_hook: {:?}",
        cleanup_elapsed
    );
    assert!(report.worktree_removed);
    assert!(report.worktree_pruned);
    assert!(report.branch_deleted);
    assert!(!wt_to_delete.worktree_path.exists());
    assert!(
        !git_succeeds(
            &local_repo,
            &[
                "show-ref",
                "--verify",
                &format!("refs/heads/{}", wt_to_delete.branch_name)
            ]
        )
        .await
    );

    let wt702 = ensure_handle.await.unwrap().unwrap();
    assert!(wt702.worktree_path.exists());
}

#[tokio::test]
async fn own_commits_keep_full_messages_and_leave_out_merged_upstream_work() {
    let (_dir, _bare, repo) = setup_bare_and_clone().await;
    let git = |args: &'static [&'static str]| {
        let repo = repo.clone();
        async move { run_git(&repo, args).await.unwrap() }
    };
    let base = git(&["rev-parse", "HEAD"]).await;

    git(&["checkout", "-b", "task"]).await;
    git(&["commit", "--allow-empty", "-m", "fix: first", "-m", "Why it broke.\n\nRefs #7"]).await;
    git(&["checkout", "main"]).await;
    git(&["commit", "--allow-empty", "-m", "feat: upstream"]).await;
    git(&["checkout", "task"]).await;
    git(&["merge", "--no-ff", "--no-edit", "main"]).await;
    git(&["commit", "--allow-empty", "-m", "fix: second"]).await;
    let head = git(&["rev-parse", "HEAD"]).await;

    let commits = list_own_commits(&repo, "task", &[&base]).await.unwrap();
    let subjects: Vec<&str> = commits.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["fix: second", "fix: first"]);
    assert_eq!(commits[0].sha, head);
    assert_eq!(commits[0].body, "");
    assert_eq!(commits[1].body, "Why it broke.\n\nRefs #7");

    assert!(list_own_commits(&repo, "task", &["task"]).await.unwrap().is_empty());
    assert_eq!(
        existing_default_branch_refs(&repo, "main").await,
        ["refs/heads/main", "refs/remotes/origin/main"]
    );
}

#[tokio::test]
async fn prepare_integration_squashes_multi_commit_branch_and_preserves_single_commit_or_opt_out() {
    let (_dir, _bare, local_repo) = setup_bare_and_clone().await;
    let wt_root = _dir.path().join("worktrees");
    let bootstrap = WorktreeBootstrapConfig::default();

    // 1. Multi-commit branch with upstream advancement -> squashed into 1 linear commit on rebase
    let wt1 = ensure_worktree(&local_repo, "main", &wt_root, 801, "Squash rebase", None, &bootstrap)
        .await
        .unwrap();
    fs::write(wt1.worktree_path.join("a.txt"), "v1\n").unwrap();
    run_git(&wt1.worktree_path, &["add", "a.txt"]).await.unwrap();
    run_git(&wt1.worktree_path, &["commit", "-m", "feat: implement feature (#801)"]).await.unwrap();

    fs::write(wt1.worktree_path.join("a.txt"), "v2\n").unwrap();
    run_git(&wt1.worktree_path, &["add", "a.txt"]).await.unwrap();
    run_git(&wt1.worktree_path, &["commit", "-m", "fix: address verify feedback"]).await.unwrap();

    fs::write(wt1.worktree_path.join("b.txt"), "extra\n").unwrap();
    run_git(&wt1.worktree_path, &["add", "b.txt"]).await.unwrap();
    run_git(&wt1.worktree_path, &["commit", "-m", "test: add regression test"]).await.unwrap();

    // Advance upstream main on an unrelated file
    fs::write(local_repo.join("upstream.txt"), "from main\n").unwrap();
    run_git(&local_repo, &["add", "upstream.txt"]).await.unwrap();
    run_git(&local_repo, &["commit", "-m", "chore: upstream change"]).await.unwrap();
    let main_before = head_commit_sha(&local_repo).await.unwrap();

    let prep1 = prepare_worktree_integration(
        &local_repo,
        &wt1.worktree_path,
        "main",
        IntegrationStrategy::Rebase,
        false,
        true,
    )
    .await
    .unwrap();
    assert!(!prep1.had_conflicts);
    assert_eq!(prep1.squashed_commit_count, 3);
    assert_eq!(
        prep1.squashed_commit_subjects,
        vec![
            "feat: implement feature (#801)".to_string(),
            "fix: address verify feedback".to_string(),
            "test: add regression test".to_string(),
        ]
    );
    let head1 = head_commit_sha(&wt1.worktree_path).await.unwrap();
    let commits1 = list_own_commits(&wt1.worktree_path, &head1, &[&main_before]).await.unwrap();
    assert_eq!(commits1.len(), 1);
    assert_eq!(commits1[0].subject, "feat: implement feature (#801)");
    assert_eq!(fs::read_to_string(wt1.worktree_path.join("a.txt")).unwrap(), "v2\n");
    assert_eq!(fs::read_to_string(wt1.worktree_path.join("b.txt")).unwrap(), "extra\n");

    // 2. Already up-to-date branch with 2 commits MUST still be squashed into 1 commit
    let wt2 = ensure_worktree(&local_repo, "main", &wt_root, 802, "Up to date squash", None, &bootstrap)
        .await
        .unwrap();
    fs::write(wt2.worktree_path.join("c.txt"), "1\n").unwrap();
    run_git(&wt2.worktree_path, &["add", "c.txt"]).await.unwrap();
    run_git(&wt2.worktree_path, &["commit", "-m", "fix: initial fix (#802)"]).await.unwrap();
    fs::write(wt2.worktree_path.join("c.txt"), "2\n").unwrap();
    run_git(&wt2.worktree_path, &["add", "c.txt"]).await.unwrap();
    run_git(&wt2.worktree_path, &["commit", "-m", "fix: followup"]).await.unwrap();

    let prep2 = prepare_worktree_integration(
        &local_repo,
        &wt2.worktree_path,
        "main",
        IntegrationStrategy::Rebase,
        false,
        true,
    )
    .await
    .unwrap();
    assert!(prep2.already_up_to_date);
    assert_eq!(prep2.squashed_commit_count, 2);
    let head2 = head_commit_sha(&wt2.worktree_path).await.unwrap();
    let commits2 = list_own_commits(&wt2.worktree_path, &head2, &[&main_before]).await.unwrap();
    assert_eq!(commits2.len(), 1);
    assert_eq!(commits2[0].subject, "fix: initial fix (#802)");
    assert_eq!(fs::read_to_string(wt2.worktree_path.join("c.txt")).unwrap(), "2\n");

    // 3. Single commit branch is untouched (same SHA, squashed_commit_count == 0)
    let prep2_again = prepare_worktree_integration(
        &local_repo,
        &wt2.worktree_path,
        "main",
        IntegrationStrategy::Rebase,
        false,
        true,
    )
    .await
    .unwrap();
    assert_eq!(prep2_again.squashed_commit_count, 0);
    assert_eq!(head_commit_sha(&wt2.worktree_path).await.unwrap(), head2);

    // 4. Opting out (`squash_commits = false`) preserves all commits
    let wt3 = ensure_worktree(&local_repo, "main", &wt_root, 803, "No squash", None, &bootstrap)
        .await
        .unwrap();
    fs::write(wt3.worktree_path.join("d.txt"), "1\n").unwrap();
    run_git(&wt3.worktree_path, &["add", "d.txt"]).await.unwrap();
    run_git(&wt3.worktree_path, &["commit", "-m", "feat: first (#803)"]).await.unwrap();
    fs::write(wt3.worktree_path.join("d.txt"), "2\n").unwrap();
    run_git(&wt3.worktree_path, &["add", "d.txt"]).await.unwrap();
    run_git(&wt3.worktree_path, &["commit", "-m", "feat: second (#803)"]).await.unwrap();

    let prep3 = prepare_worktree_integration(
        &local_repo,
        &wt3.worktree_path,
        "main",
        IntegrationStrategy::Rebase,
        false,
        false,
    )
    .await
    .unwrap();
    assert_eq!(prep3.squashed_commit_count, 0);
    let head3 = head_commit_sha(&wt3.worktree_path).await.unwrap();
    let commits3 = list_own_commits(&wt3.worktree_path, &head3, &[&main_before]).await.unwrap();
    assert_eq!(commits3.len(), 2);
}
