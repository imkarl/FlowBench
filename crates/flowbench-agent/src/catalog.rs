use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use flowbench_core::{AgentKind, ProxyConfig};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::discovery::{build_sanitized_env_with_proxy, resolve_agent_binary};

const EFFORT_ORDER: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelCatalogItem {
    /// Clean model ID without baked-in thinking tier suffix (e.g. `gemini-4-neon`, `opus`, `gpt-6.2-sol`).
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    /// Reasoning effort tiers natively supported by this model (empty = model has no separate effort selector).
    #[serde(default)]
    pub supported_efforts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCatalogEntry {
    pub agent: AgentKind,
    pub id: String,
    pub display_name: String,
    pub available: bool,
    pub resolved_path: Option<String>,
    pub skipped_shims: Vec<String>,
    pub version: Option<String>,
    pub models: Vec<String>,
    #[serde(default)]
    pub model_entries: Vec<ModelCatalogItem>,
    pub default_model: Option<String>,
    pub supports_thinking: bool,
    #[serde(default)]
    pub effort_note: Option<String>,
    pub notes: Option<String>,
}

/// Probes all 4 built-in Coding Agent CLIs without relying on CodeMux shims.
pub async fn probe_agent_catalog(
    global_overrides: &HashMap<String, String>,
    probe_live_models: bool,
) -> Vec<AgentCatalogEntry> {
    let empty_proxies = HashMap::new();
    probe_agent_catalog_with_proxies(
        global_overrides,
        &ProxyConfig::default(),
        &empty_proxies,
        probe_live_models,
    )
    .await
}

pub async fn probe_agent_catalog_with_proxies(
    global_overrides: &HashMap<String, String>,
    default_proxy: &ProxyConfig,
    per_agent_proxies: &HashMap<String, ProxyConfig>,
    probe_live_models: bool,
) -> Vec<AgentCatalogEntry> {
    let mut entries = Vec::new();
    for agent in AgentKind::builtin_all() {
        let effective_proxy = per_agent_proxies
            .get(&agent.as_db_str())
            .unwrap_or(default_proxy);
        entries.push(
            probe_single_agent(&agent, global_overrides, effective_proxy, probe_live_models).await,
        );
    }
    entries
}

pub async fn probe_single_agent(
    agent: &AgentKind,
    global_overrides: &HashMap<String, String>,
    proxy: &ProxyConfig,
    probe_live_models: bool,
) -> AgentCatalogEntry {
    let discovered = resolve_agent_binary(agent, None, global_overrides);
    let resolved_path = discovered
        .as_ref()
        .map(|d| d.path.to_string_lossy().to_string());
    let skipped_shims = discovered
        .as_ref()
        .map(|d| {
            d.skipped_shims
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();

    let (mut model_entries, mut default_model, effort_note) = builtin_models_for(agent);
    let mut version = None;
    let mut notes = None;

    if let Some(disc) = &discovered {
        if probe_live_models {
            version = run_probe_command(&disc.path, &["--version"], proxy, Duration::from_secs(3))
                .await
                .and_then(|out| out.lines().next().map(|l| l.trim().to_string()))
                .filter(|s| !s.is_empty());

            match agent {
                AgentKind::Agy => {
                    if let Some(out) =
                        run_probe_command(&disc.path, &["models"], proxy, Duration::from_secs(6))
                            .await
                    {
                        let parsed = parse_agy_model_entries(&out);
                        if !parsed.is_empty() {
                            model_entries = parsed;
                        }
                    }
                }
                AgentKind::Opencode => {
                    if let Some(out) =
                        run_probe_command(&disc.path, &["models"], proxy, Duration::from_secs(5))
                            .await
                    {
                        let parsed = parse_model_lines(&out);
                        if !parsed.is_empty() {
                            model_entries = parsed
                                .into_iter()
                                .map(|id| ModelCatalogItem {
                                    id,
                                    display_name: None,
                                    supported_efforts: vec![],
                                })
                                .collect();
                        }
                    }
                }
                AgentKind::Claude => {
                    let (cfg_default, extra_models) = read_claude_settings_models();
                    merge_claude_settings_models(
                        &mut model_entries,
                        &mut default_model,
                        cfg_default,
                        extra_models,
                    );
                }
                AgentKind::Codex => {
                    if let Some(cfg_model) = read_codex_default_model() {
                        if !model_entries.iter().any(|m| m.id == cfg_model) {
                            model_entries.insert(
                                0,
                                ModelCatalogItem {
                                    id: cfg_model.clone(),
                                    display_name: Some(format!("{cfg_model} (config.toml)")),
                                    supported_efforts: codex_efforts(),
                                },
                            );
                        }
                        default_model = Some(cfg_model);
                    }
                }
                _ => {}
            }
        }
    } else {
        notes = Some(format!(
            "未在标准路径或净化 PATH 中检测到 {} 可执行文件",
            agent.as_db_str()
        ));
    }

    let models: Vec<String> = model_entries.iter().map(|m| m.id.clone()).collect();
    if let Some(ref def) = default_model {
        if !models.is_empty() && !models.contains(def) {
            default_model = models.first().cloned();
        }
    } else {
        default_model = models.first().cloned();
    }

    AgentCatalogEntry {
        id: agent.as_db_str(),
        display_name: agent.display_name(),
        agent: agent.clone(),
        available: discovered.is_some(),
        resolved_path,
        skipped_shims,
        version,
        models,
        model_entries,
        default_model,
        supports_thinking: true,
        effort_note,
        notes,
    }
}

fn claude_efforts() -> Vec<String> {
    vec![
        "low".to_string(),
        "medium".to_string(),
        "high".to_string(),
        "xhigh".to_string(),
        "max".to_string(),
    ]
}

fn codex_efforts() -> Vec<String> {
    vec![
        "none".to_string(),
        "low".to_string(),
        "medium".to_string(),
        "high".to_string(),
        "xhigh".to_string(),
    ]
}

fn builtin_models_for(
    agent: &AgentKind,
) -> (Vec<ModelCatalogItem>, Option<String>, Option<String>) {
    match agent {
        AgentKind::Claude => {
            let mut list = vec![
                ModelCatalogItem {
                    id: "claude-opus-5-6".to_string(),
                    display_name: Some("Claude Opus 5.6".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "claude-sonnet-5-6".to_string(),
                    display_name: Some("Claude Sonnet 5.6".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "claude-haiku-5-5".to_string(),
                    display_name: Some("Claude Haiku 5.5".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "claude-opus-5-5".to_string(),
                    display_name: Some("Claude Opus 5.5".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "claude-sonnet-5-5".to_string(),
                    display_name: Some("Claude Sonnet 5.5".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "opus".to_string(),
                    display_name: Some("最新 Opus 别名 (当前 → claude-opus-5-6)".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "sonnet".to_string(),
                    display_name: Some("最新 Sonnet 别名 (当前 → claude-sonnet-5-6)".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "haiku".to_string(),
                    display_name: Some("最新 Haiku 别名 (当前 → claude-haiku-5-5)".to_string()),
                    supported_efforts: claude_efforts(),
                },
                ModelCatalogItem {
                    id: "fable".to_string(),
                    display_name: Some("最新 Fable 别名 (当前 → claude-fable-5-2)".to_string()),
                    supported_efforts: claude_efforts(),
                },
            ];
            let mut def = Some("claude-sonnet-5-6".to_string());
            let (cfg_default, extra_models) = read_claude_settings_models();
            merge_claude_settings_models(&mut list, &mut def, cfg_default, extra_models);
            (
                list,
                def,
                Some(
                    "同时支持完整模型名（如 claude-opus-5-6）与 CLI 别名（opus/sonnet/haiku）；通过 --effort <low|medium|high|xhigh|max> 原生生效"
                        .to_string(),
                ),
            )
        }
        AgentKind::Codex => {
            let mut list = vec![
                ModelCatalogItem {
                    id: "gpt-5.4".to_string(),
                    display_name: None,
                    supported_efforts: codex_efforts(),
                },
                ModelCatalogItem {
                    id: "gpt-5.3-codex".to_string(),
                    display_name: None,
                    supported_efforts: codex_efforts(),
                },
                ModelCatalogItem {
                    id: "o3".to_string(),
                    display_name: None,
                    supported_efforts: codex_efforts(),
                },
            ];
            let def = read_codex_default_model();
            if let Some(m) = &def
                && !list.iter().any(|x| &x.id == m)
            {
                list.insert(
                    0,
                    ModelCatalogItem {
                        id: m.clone(),
                        display_name: Some(format!("{m} (config.toml)")),
                        supported_efforts: codex_efforts(),
                    },
                );
            }
            (
                list,
                def.or_else(|| Some("gpt-5.4".to_string())),
                Some("通过 -c model_reasoning_effort=\"<minimal|low|medium|high|xhigh>\" 原生生效".to_string()),
            )
        }
        AgentKind::Agy => (
            vec![
                ModelCatalogItem {
                    id: "gemini-4-neon".to_string(),
                    display_name: Some("Gemini Neon".to_string()),
                    supported_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                        "xhigh".to_string(),
                    ],
                },
                ModelCatalogItem {
                    id: "gemini-4-carbon".to_string(),
                    display_name: Some("Gemini Carbon".to_string()),
                    supported_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                    ],
                },
                ModelCatalogItem {
                    id: "gemini-helium".to_string(),
                    display_name: Some("Gemini Helium".to_string()),
                    supported_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                        "xhigh".to_string(),
                    ],
                },
                ModelCatalogItem {
                    id: "gemini-4-hydrogen".to_string(),
                    display_name: Some("Gemini Hydrogen".to_string()),
                    supported_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                        "xhigh".to_string(),
                    ],
                },
                ModelCatalogItem {
                    id: "claude-opus-5-5".to_string(),
                    display_name: Some("Claude Opus 5.5".to_string()),
                    supported_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                    ],
                },
                ModelCatalogItem {
                    id: "claude-sonnet-5-5".to_string(),
                    display_name: Some("Claude Sonnet 5.5".to_string()),
                    supported_efforts: vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                    ],
                },
                ModelCatalogItem {
                    id: "gemini-pro-orchestrator-neon".to_string(),
                    display_name: Some("Orchestrator (Neon)".to_string()),
                    supported_efforts: vec![],
                },
                ModelCatalogItem {
                    id: "gemini-pro-orchestrator".to_string(),
                    display_name: Some("Orchestrator (Carbon)".to_string()),
                    supported_efforts: vec![],
                },
            ],
            Some("gemini-4-neon".to_string()),
            Some("使用基础模型名 + --effort <档位> 原生生效（已自动归并 agy models 档位后缀，避免冲突）".to_string()),
        ),
        AgentKind::Opencode => (
            vec![
                ModelCatalogItem {
                    id: "opencode/big-pickle".to_string(),
                    display_name: None,
                    supported_efforts: vec![],
                },
                ModelCatalogItem {
                    id: "zhipuai-coding-plan/glm-5.4".to_string(),
                    display_name: None,
                    supported_efforts: vec![],
                },
            ],
            None,
            Some("OpenCode 仅部分模型支持 #variant 思考档位；建议保持 Default（避免 Variant unavailable）".to_string()),
        ),
        AgentKind::Custom(_) => (vec![], None, None),
    }
}

/// Splits an `agy` model ID like `gemini-4-neon-xhigh` into `("gemini-4-neon", Some("xhigh"))`.
pub fn split_agy_model_effort_suffix(model: &str) -> (&str, Option<&str>) {
    let lower = model.to_ascii_lowercase();
    for tier in ["xhigh", "medium", "none", "low", "high", "max"] {
        let suf = format!("-{tier}");
        if lower.ends_with(&suf) && model.len() > suf.len() {
            return (&model[..model.len() - suf.len()], Some(tier));
        }
    }
    (model, None)
}

fn strip_display_effort_parens(display: &str) -> String {
    let trimmed = display.trim();
    for suffix in [
        " (XHigh)",
        " (High)",
        " (Medium)",
        " (Low)",
        " (None)",
        " (Max)",
    ] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            return base.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// Parses `agy models` output into clean deduplicated base models with their exact supported efforts.
/// Example input lines:
/// `gemini-4-neon-high            Gemini Neon (High)`
/// `gemini-4-neon-xhigh           Gemini Neon (XHigh)`
/// -> `ModelCatalogItem { id: "gemini-4-neon", display_name: Some("Gemini Neon"), supported_efforts: ["high", "xhigh"] }`
pub fn parse_agy_model_entries(raw: &str) -> Vec<ModelCatalogItem> {
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, ModelCatalogItem> = HashMap::new();

    for line in raw.lines() {
        // Strip carriage-return spinner fragments (`\r⠋ Fetching...\rgemini-4-neon-high ...`)
        let clean_line = line.rsplit('\r').next().unwrap_or(line).trim();
        if clean_line.is_empty()
            || clean_line.starts_with('#')
            || clean_line.starts_with("Available")
            || clean_line.starts_with("Usage")
            || clean_line.starts_with("Model")
            || clean_line.starts_with("---")
            || clean_line.contains("Fetching available models")
        {
            continue;
        }

        let mut parts = clean_line.splitn(2, char::is_whitespace);
        let Some(raw_id) = parts.next() else {
            continue;
        };
        let id_tok = raw_id.trim_matches(|c| c == '*' || c == '•');
        if id_tok.is_empty()
            || id_tok.len() > 120
            || !id_tok
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-:#@".contains(c))
        {
            continue;
        }

        let display_raw = parts.next().map(str::trim).filter(|s| !s.is_empty());
        let (base_id, maybe_tier) = split_agy_model_effort_suffix(id_tok);
        let base_display = display_raw.map(strip_display_effort_parens);

        if !map.contains_key(base_id) {
            order.push(base_id.to_string());
            map.insert(
                base_id.to_string(),
                ModelCatalogItem {
                    id: base_id.to_string(),
                    display_name: base_display,
                    supported_efforts: Vec::new(),
                },
            );
        }
        if let Some(tier) = maybe_tier
            && let Some(entry) = map.get_mut(base_id)
            && !entry.supported_efforts.iter().any(|t| t == tier)
        {
            entry.supported_efforts.push(tier.to_string());
        }
    }

    order
        .into_iter()
        .filter_map(|id| {
            let mut item = map.remove(&id)?;
            item.supported_efforts.sort_by_key(|t| {
                EFFORT_ORDER
                    .iter()
                    .position(|x| x == t)
                    .unwrap_or(EFFORT_ORDER.len())
            });
            Some(item)
        })
        .collect()
}

fn read_codex_default_model() -> Option<String> {
    let path = dirs::home_dir()?.join(".codex/config.toml");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: toml::Value = toml::from_str(&raw).ok()?;
    val.get("model")
        .and_then(toml::Value::as_str)
        .map(str::to_string)
}

fn read_claude_settings_models() -> (Option<String>, Vec<String>) {
    let Some(path) = dirs::home_dir().map(|h| h.join(".claude/settings.json")) else {
        return (None, Vec::new());
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return (None, Vec::new());
    };
    parse_claude_settings_models(&raw)
}

pub fn parse_claude_settings_models(raw: &str) -> (Option<String>, Vec<String>) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (None, Vec::new());
    };
    let default_model = val
        .get("model")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut extras = Vec::new();
    if let Some(ms) = val
        .get("modelSettings")
        .and_then(serde_json::Value::as_object)
    {
        for key in ms.keys() {
            let trimmed = key.trim();
            if !trimmed.is_empty() && !extras.iter().any(|x| x == trimmed) {
                extras.push(trimmed.to_string());
            }
        }
    }
    if let Some(env_obj) = val.get("env").and_then(serde_json::Value::as_object) {
        for env_key in [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        ] {
            if let Some(m) = env_obj
                .get(env_key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && !extras.iter().any(|x| x == m)
            {
                extras.push(m.to_string());
            }
        }
    }

    (default_model, extras)
}

fn resolve_claude_alias_to_full_id(model: &str) -> Option<&'static str> {
    match model.trim().to_ascii_lowercase().as_str() {
        "opus" => Some("claude-opus-5-6"),
        "sonnet" => Some("claude-sonnet-5-6"),
        "haiku" => Some("claude-haiku-5-5"),
        _ => None,
    }
}

pub fn merge_claude_settings_models(
    entries: &mut Vec<ModelCatalogItem>,
    default_model: &mut Option<String>,
    cfg_default: Option<String>,
    extra_models: Vec<String>,
) {
    let mut to_insert = Vec::new();
    for m in extra_models {
        if !entries.iter().any(|e| e.id == m) && !to_insert.iter().any(|x| x == &m) {
            to_insert.push(m);
        }
    }
    if let Some(ref dm) = cfg_default
        && !entries.iter().any(|e| e.id == *dm)
        && !to_insert.iter().any(|x| x == dm)
    {
        to_insert.insert(0, dm.clone());
    }
    for m in to_insert.into_iter().rev() {
        entries.insert(
            0,
            ModelCatalogItem {
                id: m.clone(),
                display_name: Some(format!("{m} (settings.json)")),
                supported_efforts: claude_efforts(),
            },
        );
    }

    if let Some(dm) = cfg_default {
        if let Some(full) = resolve_claude_alias_to_full_id(&dm) {
            *default_model = Some(full.to_string());
        } else {
            *default_model = Some(dm);
        }
    }
}

async fn run_probe_command(
    program: &PathBuf,
    args: &[&str],
    proxy: &ProxyConfig,
    timeout: Duration,
) -> Option<String> {
    let (env_map, _) = build_sanitized_env_with_proxy(&HashMap::new(), proxy);
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(env_map)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .ok()?
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        None
    }
}

pub fn parse_model_lines(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.rsplit('\r').next().unwrap_or(line).trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("Available")
            || trimmed.starts_with("Usage")
            || trimmed.starts_with("Model")
            || trimmed.starts_with("---")
        {
            continue;
        }
        if let Some(tok) = trimmed.split_whitespace().next() {
            let cleaned = tok.trim_matches(|c| c == '*' || c == '•' || c == '-');
            if !cleaned.is_empty()
                && cleaned.len() <= 120
                && cleaned
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "/._-:#@".contains(c))
                && !out.contains(&cleaned.to_string())
            {
                out.push(cleaned.to_string());
            }
        }
    }
    out
}
