use flowbench_core::*;

#[test]
fn branch_name_is_clean() {
    assert_eq!(
        make_branch_name(42, "Fix: concurrent token refresh race!"),
        "flowbench/issue-42-fix-concurrent-token-refresh-race"
    );
    assert_eq!(
        make_branch_name(7, "中文标题测试"),
        "flowbench/issue-7-task"
    );
    assert_eq!(
        make_branch_name_for_source(SOURCE_KIND_PROBLEM, 1, "Fix login crash"),
        "flowbench/problem-1-fix-login-crash"
    );
    assert_eq!(make_worktree_dir_name(SOURCE_KIND_PROBLEM, 1), "problem-1");
    assert_eq!(make_worktree_dir_name("github_issue", 1), "issue-1");
    assert_eq!(
        make_problem_work_item_id("repo1", 3),
        "repo1#problem-3"
    );
}

#[test]
fn derives_concise_title_from_problem_description() {
    assert_eq!(
        derive_problem_title("\n  ## 修复登录态刷新竞态  \n详细说明..."),
        "修复登录态刷新竞态"
    );
    assert_eq!(
        derive_problem_title("![screenshot.png](</tmp/a b/img.png>)\n点击登录报错 500"),
        "点击登录报错 500"
    );
    assert_eq!(
        derive_problem_title("![登录报错截图.png](/tmp/img.png)"),
        "登录报错截图.png"
    );
    assert_eq!(derive_problem_title("![](/tmp/img.png)"), "图片问题");
    assert_eq!(derive_problem_title("   \n  "), "未命名问题");
    assert_eq!(
        derive_problem_title("## 问题描述\n登录页白屏\n\n## 期望结果\n正常显示"),
        "登录页白屏"
    );
    assert_eq!(derive_problem_title("现状\n登录页白屏"), "现状");
    let long = "a".repeat(100);
    let derived = derive_problem_title(&long);
    assert_eq!(derived.chars().count(), 80);
    assert!(derived.ends_with('…'));
}
