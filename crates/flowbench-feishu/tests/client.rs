use flowbench_core::{SheetIdentity, SheetSummary};
use flowbench_feishu::{LarkCli, LarkError, parse_sheet_link};
use flowbench_testkit::lark::{FakeLark, PNG};

const DOC: &str = "https://t.feishu.cn/wiki/Tok1";

fn setup() -> (tempfile::TempDir, FakeLark, LarkCli) {
    let dir = tempfile::tempdir().unwrap();
    let fake = FakeLark::new(dir.path());
    let cli = LarkCli::with_binary(&fake.binary);
    (dir, fake, cli)
}

async fn first_sheet(cli: &LarkCli) -> (String, SheetSummary) {
    let book = cli.workbook(DOC, SheetIdentity::User).await.unwrap();
    (book.token, book.sheets[0].clone())
}

#[test]
fn accepts_only_https_feishu_document_links() {
    let link = parse_sheet_link(" https://a.feishu.cn/wiki/Tok1?sheet=abc123&x=1#f ").unwrap();
    assert_eq!(link.doc_url, "https://a.feishu.cn/wiki/Tok1");
    assert_eq!(link.sheet_id.as_deref(), Some("abc123"));
    assert_eq!(
        parse_sheet_link("https://a.larksuite.com/sheets/abc")
            .unwrap()
            .sheet_id,
        None
    );
    for bad in [
        "",
        "Tok1",
        "http://a.feishu.cn/wiki/Tok1",
        "https://feishu.cn.evil.com/wiki/Tok1",
        "https://evilfeishu.cn/wiki/Tok1",
        "https://user@a.feishu.cn/wiki/Tok1",
        "https://a.feishu.cn:8443/wiki/Tok1",
        "https://a.feishu.cn/docx/Tok1",
        "https://a.feishu.cn/wiki/--as",
        "https://a.feishu.cn/wiki/a%20b",
        "https://a.feishu.cn/wiki/a/b",
    ] {
        assert!(
            matches!(parse_sheet_link(bad), Err(LarkError::InvalidLink(_))),
            "{bad}"
        );
    }
}

#[tokio::test]
async fn reads_workbook_and_normalizes_cells() {
    let (_dir, fake, cli) = setup();
    let book = cli.workbook(DOC, SheetIdentity::Bot).await.unwrap();
    assert_eq!((book.title.as_str(), book.revision), ("问题记录", 11));
    assert_eq!(book.sheets.len(), 1, "embedded Base tables are not sheets");

    let data = cli
        .sheet(&book.token, &book.sheets[0], SheetIdentity::Bot)
        .await
        .unwrap();
    let numbers: Vec<u32> = data.rows.iter().map(|r| r.row).collect();
    assert_eq!(numbers, vec![1, 3, 4, 5, 6], "blank rows are dropped");
    let row3 = &data.rows[1];
    assert_eq!(row3.cells[4].mentions, vec!["@甲", "@乙"]);
    assert_eq!(row3.cells[2].images[0].token, "imgA");
    assert_eq!(data.rows[2].cells[2].attachments[0].name, "a.mp4");

    let status = cli.status().await;
    assert!(status.installed && status.user.available);
    assert_eq!(status.user.name.as_deref(), Some("测试用户"));

    // Nothing but the known read commands may ever run.
    let allowed = [
        "sheets +workbook-info ",
        "sheets +cells-get ",
        "sheets +sheet-info ",
        "sheets +float-image-list ",
        "docs +media-download ",
        "auth status",
        "--version",
    ];
    for call in fake.calls() {
        assert!(allowed.iter().any(|a| call.starts_with(a)), "{call}");
    }
}

#[tokio::test]
async fn continues_truncated_reads_from_the_next_row() {
    let (_dir, fake, cli) = setup();
    let page = |rows: &str, cells: &str, more: bool| {
        format!(
            r#"{{"ok":true,"data":{{"has_more":{more},"revision":11,"ranges":[{{"truncated":{more},"col_indices":["A"],"row_indices":[{rows}],"cells":[{cells}]}}]}}}}"#
        )
    };
    fake.set(
        "cells-A1:E6",
        &page("1,2", r#"[{"value":"h"}],[{"value":"a"}]"#, true),
    );
    fake.set("cells-A3:E6", &page("3", r#"[{"value":7}]"#, false));
    let (token, sheet) = first_sheet(&cli).await;
    let data = cli
        .sheet(&token, &sheet, SheetIdentity::User)
        .await
        .unwrap();
    let texts: Vec<_> = data
        .rows
        .iter()
        .map(|r| (r.row, r.cells[0].text.as_str()))
        .collect();
    assert_eq!(texts, vec![(1, "h"), (2, "a"), (3, "7")]);

    // A response that makes no progress must not loop forever or pass as complete.
    fake.set("cells-A3:E6", &page("", "", true));
    assert!(
        cli.sheet(&token, &sheet, SheetIdentity::User)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn places_floating_images_and_fills_vertical_merges() {
    let (_dir, fake, cli) = setup();
    fake.set(
        "floats",
        r#"{"ok":true,"data":{"sheets":[{"float_images":[{"address":"C6","image_token":"flt1","position":{"col":"C","row":5},"size":{"width":3.5,"height":2}}]}]}}"#,
    );
    fake.set(
        "info",
        r#"{"ok":true,"data":{"merged_cells":[{"range":"B3:B4"},{"range":"A6:B6"}]}}"#,
    );
    let (token, sheet) = first_sheet(&cli).await;
    let data = cli
        .sheet(&token, &sheet, SheetIdentity::User)
        .await
        .unwrap();
    let row = |n: u32| data.rows.iter().find(|r| r.row == n).unwrap();
    assert_eq!(row(6).cells[2].images[0].token, "flt1");
    assert_eq!(row(4).cells[1].text, "1. 断网\n2. 重试");
    assert_eq!(row(6).cells[1].text, "步骤");
}

#[tokio::test]
async fn downloads_images_and_reports_denied_export_without_fallback() {
    let (_dir, fake, cli) = setup();
    let bytes = cli
        .download_image("imgA", SheetIdentity::User)
        .await
        .unwrap();
    assert_eq!(bytes, PNG);

    fake.deny("download");
    assert_eq!(
        cli.download_image("imgA", SheetIdentity::User).await,
        Err(LarkError::NoExportPermission)
    );
    assert!(!fake.calls().iter().any(|c| c.contains("preview")));
}

#[tokio::test]
async fn reports_missing_login_and_missing_cli() {
    let (_dir, fake, cli) = setup();
    fake.set(
        "workbook",
        r#"{"ok": false,"error":{"type":"authentication","subtype":"token_missing","message":"need_user_authorization"}}"#,
    );
    assert_eq!(
        cli.workbook(DOC, SheetIdentity::User).await.unwrap_err(),
        LarkError::NotLoggedIn
    );
    let missing = LarkCli::with_binary("/nonexistent/lark-cli");
    assert!(missing.workbook(DOC, SheetIdentity::User).await.is_err());
}

#[tokio::test]
async fn replaces_exactly_one_cell_and_only_its_expected_text() {
    let (_dir, fake, cli) = setup();
    let (token, sheet) = first_sheet(&cli).await;
    fake.set(
        "cells-F3:F3",
        r#"{"ok":true,"data":{"revision":12,"ranges":[{"col_indices":["F"],"row_indices":[3],"cells":[[{"value":"待认领"}]]}]}}"#,
    );
    let user = SheetIdentity::User;
    let read = || cli.cell(&token, &sheet.sheet_id, 5, 3, user);
    let replace = |from, to| cli.replace_cell(&token, &sheet.sheet_id, (5, 3), from, to, user);
    let cell = read().await.unwrap();
    assert_eq!((cell.text.as_str(), cell.revision), ("待认领", 12));

    replace("验收通过", "开发中").await.unwrap();
    assert_eq!(read().await.unwrap().text, "待认领", "no match, no change");
    replace("待认领", "开发中").await.unwrap();
    assert_eq!(read().await.unwrap().text, "开发中");
    let call = fake
        .calls()
        .into_iter()
        .rfind(|c| c.contains("+cells-replace"))
        .unwrap();
    assert_eq!(
        call,
        "sheets +cells-replace --spreadsheet-token DocTok1 --sheet-id s1 --range F3:F3 \
         --find 待认领 --replacement 开发中 --match-case --match-entire-cell --as user"
    );

    let before = fake.calls().len();
    assert!(replace("", "开发中").await.is_err());
    assert!(replace("待认领", " ").await.is_err());
    assert_eq!(
        fake.calls().len(),
        before,
        "rejected before running anything"
    );

    fake.deny("replace");
    assert_eq!(
        replace("开发中", "待验收").await,
        Err(LarkError::NoWritePermission)
    );
    fake.set(
        "info",
        r#"{"ok":true,"data":{"merged_cells":[{"range":"F2:F3"}]}}"#,
    );
    let merged = |row| cli.is_merged(&token, &sheet.sheet_id, 5, row, user);
    assert!(merged(3).await.unwrap());
    assert!(!merged(4).await.unwrap());
}
