use flowbench_agent::*;

#[test]
fn groups_agy_models_into_clean_base_ids_with_supported_efforts() {
    let sample = "\r⠋ Fetching available models...\rgemini-4-neon-high            Gemini Neon (High)\n\
gemini-4-neon-xhigh           Gemini Neon (XHigh)\n\
gemini-4-neon-medium          Gemini Neon (Medium)\n\
gemini-4-neon-low             Gemini Neon (Low)\n\
gemini-4-carbon-medium        Gemini Carbon (Medium)\n\
gemini-4-carbon-high          Gemini Carbon (High)\n\
gemini-4-carbon-low           Gemini Carbon (Low)\n\
gemini-pro-orchestrator-neon  Orchestrator (Neon)\n\
claude-opus-5-5-low           Claude Opus 5.5 (Low)\n\
claude-opus-5-5-high          Claude Opus 5.5 (High)\n";

    let entries = parse_agy_model_entries(sample);
    assert_eq!(entries.len(), 4);

    assert_eq!(entries[0].id, "gemini-4-neon");
    assert_eq!(entries[0].display_name.as_deref(), Some("Gemini Neon"));
    assert_eq!(
        entries[0].supported_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );

    assert_eq!(entries[1].id, "gemini-4-carbon");
    assert_eq!(entries[1].supported_efforts, vec!["low", "medium", "high"]);

    assert_eq!(entries[2].id, "gemini-pro-orchestrator-neon");
    assert!(entries[2].supported_efforts.is_empty());

    assert_eq!(entries[3].id, "claude-opus-5-5");
    assert_eq!(entries[3].supported_efforts, vec!["low", "high"]);
}

#[test]
fn parses_claude_settings_models_and_merges_full_ids() {
    let raw = r#"{
        "model": "opus",
        "modelSettings": {
            "claude-opus-5-6": { "effortLevel": "high" },
            "claude-opus-5-7-preview": { "effortLevel": "xhigh" }
        },
        "env": {
            "ANTHROPIC_DEFAULT_SONNET_MODEL": "claude-sonnet-5-6"
        }
    }"#;
    let (cfg_default, extras) = parse_claude_settings_models(raw);
    assert_eq!(cfg_default.as_deref(), Some("opus"));
    assert!(extras.contains(&"claude-opus-5-6".to_string()));
    assert!(extras.contains(&"claude-opus-5-7-preview".to_string()));
    assert!(extras.contains(&"claude-sonnet-5-6".to_string()));

    let mut entries = vec![ModelCatalogItem {
        id: "claude-opus-5-6".to_string(),
        display_name: Some("Claude Opus 5.6".to_string()),
        supported_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
    }];
    let mut def = Some("claude-sonnet-5-6".to_string());
    merge_claude_settings_models(&mut entries, &mut def, cfg_default, extras);

    assert_eq!(def.as_deref(), Some("claude-opus-5-6"));
    assert!(entries.iter().any(|e| e.id == "claude-opus-5-7-preview"));
    assert!(entries.iter().any(|e| e.id == "claude-opus-5-6"));
}
