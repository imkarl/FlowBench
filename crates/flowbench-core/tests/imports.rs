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
fn titles_are_prefixed_with_the_document_name() {
    assert_eq!(import_title_prefix(" 验收\n记录 "), "【验收 记录】");
    assert_eq!(import_title_prefix(" "), "【在线表格】");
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

fn text_row(number: u32, problem: &str, steps: &str, expected: &str) -> ImportRow {
    let mut data = sheet();
    data.rows[1].row = number;
    for (column, text) in [(0, problem), (1, steps), (3, expected)] {
        data.rows[1].cells[column] = cell(text);
    }
    import_row(&data, number)
}

fn record(row: &ImportRow, work_item_id: Option<&str>) -> ImportRecord {
    ImportRecord {
        fingerprint: row.fingerprint.clone(),
        key: SheetRowKey::of(&row.content),
        work_item_id: work_item_id.map(str::to_string),
    }
}

/// Kind, default action, and matching tasks of every row.
fn outcomes(
    rows: &[ImportRow],
    tasks: &[DuplicateTask],
    records: &[ImportRecord],
) -> Vec<Option<(DuplicateKind, DuplicateAction, Vec<String>)>> {
    detect_duplicates(rows, tasks, records)
        .into_iter()
        .map(|d| {
            d.map(|d| {
                let ids = d.tasks.into_iter().map(|t| t.id).collect();
                (d.kind, d.default_action, ids)
            })
        })
        .collect()
}

#[test]
fn duplicates_are_recognised_by_content_wherever_the_row_is() {
    use DuplicateAction::*;
    use DuplicateKind::*;
    let old = text_row(3, "列表为空", "断网", "恢复");
    let tasks = [task("t1", "补全后的标题")];
    let records = [record(&old, Some("t1"))];
    let check = |row: ImportRow| outcomes(&[row], &tasks, &records).remove(0);
    let hit = |kind, action| Some((kind, action, vec!["t1".to_string()]));

    // Row 3 now holds another problem.
    assert_eq!(check(text_row(3, "闪退", "点击", "正常")), None);
    assert_eq!(
        check(text_row(9, "列表为空", "断网", "恢复")),
        hit(Imported, Skip)
    );
    let mut new_image = text_row(9, "列表 为空", "断网\n", "恢复");
    new_image.fingerprint = "other".into();
    assert_eq!(check(new_image), hit(Imported, Skip));
    assert_eq!(
        check(text_row(3, "列表为空", "断网两次", "恢复")),
        hit(SameProblem, Import)
    );
    assert_eq!(
        check(text_row(3, "列表空白", "断网", "恢复")),
        hit(SameDetails, Import)
    );
    // The expected result alone says nothing.
    assert_eq!(check(text_row(3, "列表空白", "", "恢复")), None);

    // Records from before the texts were kept only have the fingerprint.
    let bare = [ImportRecord {
        key: SheetRowKey::default(),
        ..record(&old, Some("t1"))
    }];
    assert_eq!(
        outcomes(&[text_row(9, "列表为空", "断网", "恢复")], &tasks, &bare),
        [hit(Imported, Skip)]
    );
    assert_eq!(
        outcomes(&[text_row(9, "列表为空", "", "")], &tasks, &bare),
        [None]
    );

    // The task is gone.
    assert_eq!(
        outcomes(&[old.clone()], &[], &[record(&old, None)]),
        [Some((ImportedThenDeleted, Pending, vec![]))]
    );
}

#[test]
fn the_same_content_outweighs_other_earlier_imports() {
    let row = text_row(3, "列表为空", "断网", "恢复");
    let steps_differ = text_row(4, "列表为空", "刷新", "恢复");
    let problem_differs = text_row(5, "闪退", "断网", "恢复");
    let tasks = [task("t1", "a"), task("t2", "b"), task("t3", "c")];
    let partial = [
        record(&problem_differs, Some("t2")),
        record(&steps_differ, Some("t1")),
    ];
    assert_eq!(
        outcomes(&[row.clone()], &tasks, &partial),
        [Some((
            DuplicateKind::SameProblem,
            DuplicateAction::Import,
            vec!["t1".into(), "t2".into()]
        ))]
    );
    let mut all = partial.to_vec();
    all.push(record(&row, Some("t3")));
    assert_eq!(
        outcomes(&[row], &tasks, &all),
        [Some((
            DuplicateKind::Imported,
            DuplicateAction::Skip,
            vec!["t3".into()]
        ))]
    );
}

#[test]
fn of_rows_sharing_an_earlier_import_only_the_last_is_imported_by_default() {
    let old = text_row(3, "列表为空", "断网", "恢复");
    let tasks = [task("t1", "a")];
    let records = [record(&old, Some("t1"))];
    let rows = [
        text_row(4, "列表为空", "刷新", "恢复"),
        text_row(5, "闪退", "点击", "正常"),
        text_row(6, "列表空白", "断网", "恢复"),
    ];
    let found = detect_duplicates(&rows, &tasks, &records);
    let first = found[0].as_ref().unwrap();
    assert_eq!(first.default_action, DuplicateAction::Skip);
    assert_eq!(first.other_rows, ["验收-v1（2020.01.01） 第 6 行"]);
    assert_eq!(found[1], None);
    let last = found[2].as_ref().unwrap();
    assert_eq!(last.default_action, DuplicateAction::Import);
    assert_eq!(last.other_rows, ["验收-v1（2020.01.01） 第 4 行"]);

    // The row that was imported is known, so it does not compete with the changed ones.
    let rows = [text_row(4, "列表为空", "刷新", "恢复"), old];
    let found = detect_duplicates(&rows, &tasks, &records);
    let changed = found[0].as_ref().unwrap();
    assert_eq!(changed.default_action, DuplicateAction::Import);
    assert!(changed.other_rows.is_empty());
    assert_eq!(found[1].as_ref().unwrap().kind, DuplicateKind::Imported);
}

#[test]
fn titles_of_other_tasks_are_compared_without_their_source() {
    let row = import_row(&sheet(), 3);
    let title = "断网后重试仍然失败，列表一直为空";
    for same in [
        title.to_string(),
        format!("【记录】{title}"),
        format!("【记录【A】】{title}"),
        format!("【验收-v1（2020.01.01）-L30】{title}"),
    ] {
        assert_eq!(
            outcomes(&[row.clone()], &[task("t1", &same)], &[]),
            [Some((
                DuplicateKind::Similar,
                DuplicateAction::Pending,
                vec!["t1".into()]
            ))],
            "{same}"
        );
    }
    for other in [
        format!("手机上{title}"),
        "【验收-v1（2020.01.01）-L3】别的问题".into(),
    ] {
        let found = outcomes(&[row.clone()], &[task("t1", &other)], &[]);
        assert_eq!(found, [None], "{other}");
    }
    // Short generic titles are not compared.
    let generic = import_row(&sheet(), 4);
    assert_eq!(outcomes(&[generic], &[task("t1", "设置页")], &[]), [None]);
}

#[test]
fn unfinished_imports_from_before_content_matching_still_load() {
    let old: DuplicateInfo = serde_json::from_value(serde_json::json!({
        "kind": "same_prefix", "tasks": [], "title_differs": true,
    }))
    .unwrap();
    assert_eq!(old.kind, DuplicateKind::Imported);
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
        other_rows: vec![],
        default_action: DuplicateAction::Pending,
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
        kind: DuplicateKind::Imported,
        tasks: vec![task("t2", "y")],
        other_rows: vec![],
        default_action: DuplicateAction::Skip,
    })));
    assert!(row.is_skipped(), "the default action applies");
}

#[test]
fn builds_task_with_prefix_sections_image_and_source_link() {
    let (title, body) = build_import_task(&import_row(&sheet(), 3), &source());
    assert_eq!(title, "【记录[A]】断网后重试仍然失败，列表一直为空");
    assert_eq!(
        body,
        "## 问题描述\n\n断网后重试仍然失败，列表一直为空\n\n## 复现步骤\n\n1. 断网\n2. 重试\n\n\
         ## 截图或录屏\n\n![a.png](/api/v1/uploads/x_a.png)\n\n## 期望表现\n\n恢复\n\n---\n\n\
         来源：[记录 A  / 验收-v1（2020.01.01） / 导入时第 3 行](https://x.feishu.cn/wiki/T?sheet=s1)"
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
    assert!(title.ends_with("】设置页图标样式不统一"));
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
        WorkItemStatus::ExternalHandling,
        WorkItemStatus::HandedOver,
    ] {
        assert_eq!(phase(status), None, "{status:?}");
    }
}

#[test]
fn the_status_row_is_matched_by_text_from_strong_to_weak() {
    use StatusRowRule::*;
    let key = |problem: &str, steps: &str, expected: &str| SheetRowKey {
        problem: problem.into(),
        steps: steps.into(),
        expected: expected.into(),
    };
    let imported = key("列表为空", "1. 断网\n2. 重试", "恢复列表");
    let find = |rows: &[(u32, SheetRowKey)]| match_status_row(rows, &imported);
    let found = |row, rule| StatusRowMatch::Found { row, rule };
    let conflict = |rule, rows: &[u32]| StatusRowMatch::Conflict {
        rule,
        rows: rows.to_vec(),
    };
    let same = || key("列表为空", "1. 断网 2. 重试 ", "恢复列表");
    let problem = |steps: &str| key("列表为空", steps, "其他");
    let details = |problem: &str| key(problem, "1. 断网\n2. 重试", "恢复列表");

    // A complete match wins over any number of partial ones, wherever the row is now.
    assert_eq!(
        find(&[
            (3, problem("a")),
            (4, details("b")),
            (9, same()),
            (10, problem("c"))
        ]),
        found(9, AllTexts)
    );
    assert_eq!(
        find(&[(3, same()), (4, same())]),
        conflict(AllTexts, &[3, 4])
    );

    // Then the problem, and only without any such row the steps with the expected result.
    assert_eq!(
        find(&[(3, details("a")), (4, problem("b"))]),
        found(4, Problem)
    );
    assert_eq!(
        find(&[(3, problem("a")), (4, problem("b")), (5, details("c"))]),
        conflict(Problem, &[3, 4]),
        "a conflict is not settled by a weaker rule"
    );
    assert_eq!(find(&[(7, details("改写过"))]), found(7, StepsAndExpected));
    assert_eq!(
        find(&[(7, details("a")), (8, details("b"))]),
        conflict(StepsAndExpected, &[7, 8])
    );

    // Steps or expected result alone are not enough.
    let half = [
        (3, key("a", "1. 断网\n2. 重试", "")),
        (4, key("b", "", "恢复列表")),
    ];
    assert_eq!(find(&half), StatusRowMatch::NotFound);
    let vague = key("", "", "恢复列表");
    assert_eq!(
        match_status_row(&[(3, vague.clone())], &vague),
        StatusRowMatch::NotIdentifiable
    );
    let short = key("列表为空", "", "恢复列表");
    assert_eq!(
        match_status_row(&[(3, key("改写过", "", "恢复列表"))], &short),
        StatusRowMatch::NotFound
    );
}

#[test]
fn row_texts_come_from_the_configured_columns() {
    let config = suggest_sheet_config(&sheet(), 1);
    let rows = sheet_row_keys(&sheet(), &config);
    assert_eq!(rows[0].0, 3, "the header is not a row");
    assert_eq!(rows[0].1.problem, "断网后重试仍然失败，列表一直为空");
    assert_eq!(rows[0].1.steps, "1. 断网\n2. 重试");
    assert_eq!(rows[0].1.expected, "恢复");

    let only_title = ImportSheetConfig {
        fields: vec![],
        ..config
    };
    assert_eq!(
        sheet_row_keys(&sheet(), &only_title)[0].1.problem,
        "断网后重试仍然失败，列表一直为空"
    );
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
