use flowbench_core::*;

fn cell(text: &str) -> SheetCell {
    SheetCell {
        text: text.to_string(),
        ..Default::default()
    }
}

fn people(names: &[&str]) -> SheetCell {
    SheetCell {
        text: names.join("\n"),
        mentions: names.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    }
}

fn image(token: &str) -> SheetCell {
    SheetCell {
        images: vec![SheetImage {
            token: token.to_string(),
            width: None,
            height: None,
        }],
        ..Default::default()
    }
}

fn sheet() -> SheetData {
    let row = |row: u32, cells: Vec<SheetCell>| SheetRow { row, cells };
    SheetData {
        sheet_id: "s1".into(),
        sheet_name: "验收-v1（2020.01.01）".into(),
        revision: 7,
        column_count: 6,
        rows: vec![
            row(
                1,
                [
                    "问题描述",
                    "复现步骤",
                    "截图或录屏",
                    "期望表现",
                    "指派给",
                    "状态",
                ]
                .map(cell)
                .to_vec(),
            ),
            row(
                3,
                vec![
                    cell("断网后重试仍然失败，列表一直为空"),
                    cell("1. 断网\n2. 重试"),
                    image("img1"),
                    cell("恢复"),
                    people(&["@甲", "@乙"]),
                    cell("待认领"),
                ],
            ),
            row(
                4,
                vec![
                    cell("设置页"),
                    cell(""),
                    cell(""),
                    cell(""),
                    people(&["@乙"]),
                    cell(""),
                ],
            ),
        ],
    }
}

fn import_row(data: &SheetData, row: u32) -> ImportRow {
    let config = suggest_sheet_config(data, 1);
    let source = data.rows.iter().find(|r| r.row == row).unwrap();
    let content = extract_row_content(source, &config).unwrap();
    ImportRow {
        id: format!("r{row}"),
        sheet_id: data.sheet_id.clone(),
        sheet_name: data.sheet_name.clone(),
        row_number: row,
        fingerprint: content.fingerprint_source(),
        status_ref: None,
        incomplete: incomplete_reasons(&content),
        images: content
            .images()
            .map(|i| ImportImage {
                token: i.token.clone(),
                status: ImportImageStatus::Ready,
                filename: "a.png".into(),
                url: "/api/v1/uploads/x_a.png".into(),
                error: None,
            })
            .collect(),
        content,
        selected: true,
        duplicate: None,
        duplicate_action: Default::default(),
        incomplete_action: Default::default(),
        enrichment: Default::default(),
        work_item_id: None,
        imported: false,
        error: None,
    }
}

fn source() -> ImportSource {
    ImportSource {
        doc_title: "记录[A]".into(),
        sheet_url: "https://x.feishu.cn/wiki/T?sheet=s1".into(),
    }
}

fn task(id: &str, title: &str) -> DuplicateTask {
    DuplicateTask {
        id: id.into(),
        title: title.into(),
        status: "queued".into(),
        archived: false,
    }
}

#[test]
fn suggests_columns_from_headers_and_uses_one_column_for_title_and_problem() {
    let cfg = suggest_sheet_config(&sheet(), 1);
    assert_eq!(cfg.title_column, Some(0));
    let roles: Vec<_> = cfg.fields.iter().map(|f| (f.column, f.role)).collect();
    assert_eq!(
        roles,
        vec![
            (0, ImportFieldRole::Problem),
            (1, ImportFieldRole::Steps),
            (2, ImportFieldRole::Media),
            (3, ImportFieldRole::Expected),
        ]
    );
}

#[test]
fn filters_combine_or_within_a_column_and_and_across_columns() {
    let data = sheet();
    let hits = |filters: &[(usize, &[&str])]| -> Vec<u32> {
        let filters: Vec<ImportFilter> = filters
            .iter()
            .map(|(column, values)| ImportFilter {
                column: *column,
                values: values.iter().map(|v| v.to_string()).collect(),
            })
            .collect();
        data.rows[1..]
            .iter()
            .filter(|r| row_matches_filters(r, &filters))
            .map(|r| r.row)
            .collect()
    };
    assert_eq!(hits(&[]), vec![3, 4]);
    assert_eq!(hits(&[(4, &[])]), vec![3, 4]);
    assert_eq!(hits(&[(4, &["@甲"])]), vec![3]);
    assert_eq!(hits(&[(4, &["@甲", "@乙"])]), vec![3, 4]);
    assert_eq!(hits(&[(4, &["@乙"]), (5, &[""])]), vec![4]);
    assert_eq!(hits(&[(4, &["@甲"]), (5, &[""])]), Vec::<u32>::new());
    // A column beyond the row counts as empty.
    assert_eq!(hits(&[(99, &[""])]), vec![3, 4]);
}

#[test]
fn prefix_survives_dashes_and_full_width_brackets() {
    let prefix = import_title_prefix("验收-v1（2020.01.01）-废弃", 23);
    assert_eq!(prefix, "【验收-v1（2020.01.01）-废弃-L23】");
    assert_eq!(strip_import_prefix(&format!("{prefix}标题")), "标题");
    assert_eq!(strip_import_prefix("【社区】标题"), "【社区】标题");
    assert_eq!(strip_import_prefix("【社区-Lx】标题"), "【社区-Lx】标题");
}

#[test]
fn completeness_checks_title_length_and_missing_details() {
    let content = |title: &str, steps: &str, expected: &str| ImportRowContent {
        title: title.into(),
        sections: [
            (ImportFieldRole::Steps, steps),
            (ImportFieldRole::Expected, expected),
        ]
        .into_iter()
        .map(|(role, text)| ImportSection {
            role,
            heading: String::new(),
            text: text.into(),
            images: vec![],
            attachments: vec![],
        })
        .collect(),
    };
    use IncompleteReason::*;
    assert_eq!(
        incomplete_reasons(&content("一二三四五六七八九", "a", "")),
        vec![TitleTooShort]
    );
    assert!(incomplete_reasons(&content("一二三四五六七八九十", "a", "")).is_empty());
    assert!(incomplete_reasons(&content("一二三四五六七八九十", "", "b")).is_empty());
    assert_eq!(
        incomplete_reasons(&content("一二三四五六七八九十", "", " ")),
        vec![StepsAndExpectedMissing]
    );
    assert_eq!(
        incomplete_reasons(&content("  ", "a", "")),
        vec![TitleMissing]
    );
    // Without either column in the sheet there is nothing to miss.
    let bare = ImportRowContent {
        title: "一二三四五六七八九十".into(),
        sections: vec![],
    };
    assert!(incomplete_reasons(&bare).is_empty());
}

#[test]
fn detects_the_three_kinds_of_duplicates() {
    let row = import_row(&sheet(), 3);
    let record = |work_item_id: Option<&str>| ImportRecord {
        doc_token: "doc".into(),
        sheet_id: "s1".into(),
        prefix: "【验收-v1（2020.01.01）-L2】".into(),
        fingerprint: row.fingerprint.clone(),
        work_item_id: work_item_id.map(str::to_string),
    };
    assert_eq!(detect_duplicate("doc", &row, &[], &[]), None);

    let moved = task("t1", "【验收-v1（2020.01.01）-L3】别的问题");
    let dup = detect_duplicate("doc", &row, &[moved], &[]).unwrap();
    assert_eq!(dup.kind, DuplicateKind::SamePrefix);
    assert!(dup.title_differs);

    // The task was reworded, but it came from this very row.
    let reworded = task("t6", "【验收-v1（2020.01.01）-L3】补全后的标题");
    let dup = detect_duplicate("doc", &row, &[reworded], &[record(Some("t6"))]).unwrap();
    assert_eq!(dup.kind, DuplicateKind::SamePrefix);
    assert!(!dup.title_differs);

    // L3 must not match L30.
    let other_line = task("t2", "【验收-v1（2020.01.01）-L30】别的问题");
    assert_eq!(detect_duplicate("doc", &row, &[other_line], &[]), None);

    let old_title = task("t3", "断网后重试仍然失败，列表一直为空");
    let dup = detect_duplicate("doc", &row, &[old_title], &[]).unwrap();
    assert_eq!(dup.kind, DuplicateKind::Similar);

    let renamed = task("t4", "已改名");
    let dup = detect_duplicate("doc", &row, &[renamed], &[record(Some("t4"))]).unwrap();
    assert_eq!(dup.kind, DuplicateKind::Similar);

    let dup = detect_duplicate("doc", &row, &[], &[record(None)]).unwrap();
    assert_eq!(dup.kind, DuplicateKind::ImportedThenDeleted);
    assert_eq!(detect_duplicate("other", &row, &[], &[record(None)]), None);

    // Short generic titles are not compared.
    let generic = import_row(&sheet(), 4);
    assert_eq!(
        detect_duplicate("doc", &generic, &[task("t5", "设置页")], &[]),
        None
    );
}

#[test]
fn rows_block_until_every_question_is_answered() {
    let mut row = import_row(&sheet(), 4);
    assert_eq!(row.blocking_reason(), Some("尚未选择如何处理信息不全"));
    row.incomplete_action = IncompleteAction::Enrich;
    assert_eq!(row.blocking_reason(), Some("Agent 补全结果尚未审核"));
    row.enrichment.review = EnrichReview::KeepOriginal;
    assert_eq!(row.blocking_reason(), None);

    let similar = DuplicateInfo {
        kind: DuplicateKind::Similar,
        tasks: vec![task("t1", "x")],
        title_differs: false,
    };
    assert!(row.set_duplicate(Some(similar.clone())));
    assert_eq!(row.blocking_reason(), Some("尚未选择如何处理重复"));
    row.duplicate_action = DuplicateAction::Import;
    assert!(
        !row.set_duplicate(Some(similar)),
        "same result keeps the decision"
    );
    assert_eq!(row.blocking_reason(), None);

    assert!(row.set_duplicate(Some(DuplicateInfo {
        kind: DuplicateKind::SamePrefix,
        tasks: vec![task("t2", "y")],
        title_differs: false,
    })));
    assert!(row.is_skipped(), "same prefix is skipped by default");
}

#[test]
fn builds_task_with_prefix_sections_image_and_source_link() {
    let (title, body) = build_import_task(&import_row(&sheet(), 3), &source());
    assert_eq!(
        title,
        "【验收-v1（2020.01.01）-L3】断网后重试仍然失败，列表一直为空"
    );
    assert_eq!(
        body,
        "## 问题描述\n\n断网后重试仍然失败，列表一直为空\n\n## 复现步骤\n\n1. 断网\n2. 重试\n\n\
         ## 截图或录屏\n\n![a.png](/api/v1/uploads/x_a.png)\n\n## 期望表现\n\n恢复\n\n---\n\n\
         来源：[记录 A  / 验收-v1（2020.01.01） / 第 3 行](https://x.feishu.cn/wiki/T?sheet=s1)"
    );
}

#[test]
fn accepted_enrichment_replaces_text_and_lists_inferred_content() {
    let mut row = import_row(&sheet(), 4);
    row.incomplete_action = IncompleteAction::Enrich;
    row.enrichment.output = Some(EnrichOutput {
        inferred: vec!["页面是设置页".into()],
        ..Default::default()
    });
    row.enrichment.reviewed = Some(ImportRowFields {
        title: "设置页图标样式不统一".into(),
        problem: "弹窗图标是线条样式".into(),
        steps: String::new(),
        expected: "换成实心".into(),
    });

    // Not accepted: the original stays.
    row.enrichment.review = EnrichReview::KeepOriginal;
    let (title, body) = build_import_task(&row, &source());
    assert!(title.ends_with("】设置页"));
    assert!(!body.contains("推断"));

    row.enrichment.review = EnrichReview::Accepted;
    let (title, body) = build_import_task(&row, &source());
    assert!(title.ends_with("-L4】设置页图标样式不统一"));
    assert!(body.contains("## 期望表现\n\n换成实心"));
    assert!(!body.contains("## 复现步骤"));
    assert!(body.contains("由 Agent 推断") && body.contains("- 页面是设置页"));
}

#[test]
fn attachment_names_are_not_repeated_and_blank_rows_are_dropped() {
    let cfg = suggest_sheet_config(&sheet(), 1);
    let mut media = cell("a.mp4");
    media.attachments.push(SheetAttachment {
        token: "t".into(),
        name: "a.mp4".into(),
        mime_type: "video/mp4".into(),
    });
    let row = SheetRow {
        row: 9,
        cells: vec![cell("标题"), cell(""), media],
    };
    let content = extract_row_content(&row, &cfg).unwrap();
    assert_eq!(content.sections[2].text, "");
    assert_eq!(content.sections[2].attachments.len(), 1);

    let unrelated = SheetRow {
        row: 10,
        cells: vec![cell(""), cell(""), cell(""), cell(""), people(&["@甲"])],
    };
    assert_eq!(extract_row_content(&unrelated, &cfg), None);
}

#[test]
fn only_known_status_values_may_be_replaced() {
    use SheetStatusPhase::*;
    assert_eq!(InProgress.target(), "开发中");
    assert_eq!(InProgress.replaceable(), ["待认领", "验收未通过"]);
    assert_eq!(ReadyForAcceptance.target(), "待验收");
    assert_eq!(
        ReadyForAcceptance.replaceable(),
        ["开发中", "待认领", "验收未通过"]
    );

    let phase = SheetStatusPhase::for_work_item;
    assert_eq!(phase(WorkItemStatus::Preparing), Some(InProgress));
    assert_eq!(phase(WorkItemStatus::Implementing), Some(InProgress));
    assert_eq!(phase(WorkItemStatus::Completed), Some(ReadyForAcceptance));
    for status in [
        WorkItemStatus::Queued,
        WorkItemStatus::PausedForDecision,
        WorkItemStatus::AwaitingApproval,
        WorkItemStatus::Delivered,
        WorkItemStatus::Failed,
        WorkItemStatus::Cancelled,
    ] {
        assert_eq!(phase(status), None, "{status:?}");
    }
}

#[test]
fn the_status_row_is_found_by_content_not_by_number() {
    let row = |row: u32, title: &str, steps: &str| SheetRow {
        row,
        cells: vec![cell(title), cell(steps)],
    };
    let with = |rows: Vec<SheetRow>| SheetData { rows, ..sheet() };
    let config = ImportSheetConfig {
        status_column: Some(5),
        ..suggest_sheet_config(&sheet(), 1)
    };
    let print = |c: &ImportRowContent| c.fingerprint_source();
    let content = extract_row_content(&row(3, "列表为空", "断网"), &config).unwrap();
    let expected = SheetStatusRef {
        column: 5,
        header: "状态".into(),
        fingerprint: print(&content),
        title: content.title.clone(),
        config,
    };
    let find = |rows| locate_status_row(&with(rows), &expected, 3, print);

    assert_eq!(find(vec![row(3, "列表为空", "断网")]), Some(3));
    let moved = vec![row(3, "新插入的问题", "x"), row(4, "列表为空", "断网")];
    assert_eq!(find(moved), Some(4));
    let edited = vec![row(3, "列表为空", "断网后重试")];
    assert_eq!(find(edited), Some(3), "a unique title is enough");

    let twice = vec![row(4, "列表为空", "断网"), row(5, "列表为空", "断网")];
    assert_eq!(find(twice), None, "ambiguous content");
    let titles = vec![row(3, "列表为空", "a"), row(4, "列表为空", "b")];
    assert_eq!(find(titles), None, "ambiguous title");
    assert_eq!(find(vec![row(3, "另一个问题", "断网")]), None);
}

#[test]
fn suggests_the_status_column_by_its_header() {
    assert_eq!(suggest_sheet_config(&sheet(), 1).status_column, Some(5));
    let mut data = sheet();
    data.rows[0].cells[4] = cell("网络状态");
    assert_eq!(
        suggest_sheet_config(&data, 1).status_column,
        Some(5),
        "an exact header wins"
    );
    data.rows[0].cells[4] = cell("指派给");
    data.rows[0].cells[5] = cell("备注");
    assert_eq!(suggest_sheet_config(&data, 1).status_column, None);
}
