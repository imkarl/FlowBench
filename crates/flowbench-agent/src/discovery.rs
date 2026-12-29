use std::collections::HashMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;

use flowbench_core::{AgentKind, ProxyConfig, ProxyMode, redact_proxy_url};
use serde::{Deserialize, Serialize};

/// Environment variables that MUST be stripped from child agent subprocesses
/// to avoid nested terminal wrappers or recursive CLI guard rejections.
pub const STRIPPED_ENV_VARS: &[&str] =
    &["CODEMUX_TERMINAL", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT"];

pub const PROXY_ENV_KEYS: &[&str] = &[
    "HTTP_PROXY",
    "http_proxy",
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "NO_PROXY",
    "no_proxy",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedSystemProxy {
    pub source: String,
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub no_proxy: Option<String>,
}

impl DetectedSystemProxy {
    pub fn has_any(&self) -> bool {
        self.http_proxy.is_some() || self.https_proxy.is_some() || self.all_proxy.is_some()
    }

    pub fn redacted(&self) -> Self {
        Self {
            source: self.source.clone(),
            http_proxy: self.http_proxy.as_deref().map(redact_proxy_url),
            https_proxy: self.https_proxy.as_deref().map(redact_proxy_url),
            all_proxy: self.all_proxy.as_deref().map(redact_proxy_url),
            no_proxy: self.no_proxy.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveProxySummary {
    pub mode: ProxyMode,
    pub source: String,
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub no_proxy: Option<String>,
}

/// Parses macOS `scutil --proxy` output into structured HTTP / HTTPS / SOCKS / NO_PROXY settings.
pub fn parse_macos_scutil_proxy(raw: &str) -> DetectedSystemProxy {
    let mut kv: HashMap<String, String> = HashMap::new();
    let mut exceptions: Vec<String> = Vec::new();
    let mut in_exceptions = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("ExceptionsList") && trimmed.contains("<array>") {
            in_exceptions = true;
            continue;
        }
        if in_exceptions {
            if trimmed == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = trimmed.split_once(':') {
                let item = val.trim();
                if !item.is_empty() {
                    exceptions.push(item.to_string());
                }
            }
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            kv.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    let enabled = |key: &str| kv.get(key).map(|v| v == "1").unwrap_or(false);

    let http_proxy = if enabled("HTTPEnable") {
        match (kv.get("HTTPProxy"), kv.get("HTTPPort")) {
            (Some(host), Some(port)) if !host.is_empty() && !port.is_empty() => {
                Some(format!("http://{host}:{port}"))
            }
            _ => None,
        }
    } else {
        None
    };

    let https_proxy = if enabled("HTTPSEnable") {
        match (kv.get("HTTPSProxy"), kv.get("HTTPSPort")) {
            (Some(host), Some(port)) if !host.is_empty() && !port.is_empty() => {
                Some(format!("http://{host}:{port}"))
            }
            _ => None,
        }
    } else {
        None
    };

    let all_proxy = if enabled("SOCKSEnable") {
        match (kv.get("SOCKSProxy"), kv.get("SOCKSPort")) {
            (Some(host), Some(port)) if !host.is_empty() && !port.is_empty() => {
                Some(format!("socks5://{host}:{port}"))
            }
            _ => None,
        }
    } else {
        None
    };

    let no_proxy = if exceptions.is_empty() {
        None
    } else {
        Some(exceptions.join(","))
    };

    DetectedSystemProxy {
        source: "macos_scutil".to_string(),
        http_proxy,
        https_proxy,
        all_proxy,
        no_proxy,
    }
}

/// Detects the active OS system proxy (macOS `scutil --proxy` first so LaunchAgents inherit
/// macOS System Network Proxy settings automatically, falling back to inherited env vars).
pub fn detect_system_proxy() -> DetectedSystemProxy {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = StdCommand::new("scutil").arg("--proxy").output()
            && out.status.success()
        {
            let parsed = parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout));
            if parsed.has_any() {
                return parsed;
            }
        }
    }

    let env_map: HashMap<String, String> = env::vars().collect();
    detect_proxy_from_env(&env_map)
}

pub fn detect_proxy_from_env(env_map: &HashMap<String, String>) -> DetectedSystemProxy {
    let pick = |upper: &str, lower: &str| {
        env_map
            .get(upper)
            .or_else(|| env_map.get(lower))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let http_proxy = pick("HTTP_PROXY", "http_proxy");
    let https_proxy = pick("HTTPS_PROXY", "https_proxy");
    let all_proxy = pick("ALL_PROXY", "all_proxy");
    let no_proxy = pick("NO_PROXY", "no_proxy");
    let source = if http_proxy.is_some() || https_proxy.is_some() || all_proxy.is_some() {
        "environment".to_string()
    } else {
        "none".to_string()
    };
    DetectedSystemProxy {
        source,
        http_proxy,
        https_proxy,
        all_proxy,
        no_proxy,
    }
}

fn merge_loopback_no_proxy(existing: Option<&str>) -> String {
    let mut items: Vec<String> = Vec::new();
    let mut push = |entry: &str| {
        let trimmed = entry.trim();
        if !trimmed.is_empty() && !items.iter().any(|x| x.eq_ignore_ascii_case(trimmed)) {
            items.push(trimmed.to_string());
        }
    };
    if let Some(raw) = existing {
        for part in raw.split(',') {
            push(part);
        }
    }
    for required in ["127.0.0.1", "localhost", "::1"] {
        push(required);
    }
    items.join(",")
}

/// Applies `ProxyConfig` cleanly to a child process environment map and returns a redacted summary.
pub fn apply_proxy_config_to_env(
    env_map: &mut HashMap<String, String>,
    proxy: &ProxyConfig,
    detected_system: Option<&DetectedSystemProxy>,
) -> EffectiveProxySummary {
    let inherited = detect_proxy_from_env(env_map);

    for key in PROXY_ENV_KEYS {
        env_map.remove(*key);
    }

    match proxy.mode {
        ProxyMode::Direct => EffectiveProxySummary {
            mode: ProxyMode::Direct,
            source: "direct".to_string(),
            http_proxy: None,
            https_proxy: None,
            all_proxy: None,
            no_proxy: None,
        },
        ProxyMode::System => {
            let sys = detected_system
                .filter(|d| d.has_any())
                .cloned()
                .unwrap_or(inherited);
            let http = sys.http_proxy.clone();
            let https = sys.https_proxy.clone().or_else(|| http.clone());
            let all = sys.all_proxy.clone();
            let no_proxy = if http.is_some() || https.is_some() || all.is_some() {
                Some(merge_loopback_no_proxy(sys.no_proxy.as_deref()))
            } else {
                None
            };

            inject_proxy_pairs(
                env_map,
                http.as_deref(),
                https.as_deref(),
                all.as_deref(),
                no_proxy.as_deref(),
            );

            EffectiveProxySummary {
                mode: ProxyMode::System,
                source: sys.source,
                http_proxy: http.as_deref().map(redact_proxy_url),
                https_proxy: https.as_deref().map(redact_proxy_url),
                all_proxy: all.as_deref().map(redact_proxy_url),
                no_proxy,
            }
        }
        ProxyMode::Custom => {
            let clean = |v: &Option<String>| {
                v.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let http = clean(&proxy.http_proxy);
            let https = clean(&proxy.https_proxy).or_else(|| http.clone());
            let all = clean(&proxy.all_proxy);
            let no_proxy = if http.is_some() || https.is_some() || all.is_some() {
                Some(merge_loopback_no_proxy(clean(&proxy.no_proxy).as_deref()))
            } else {
                None
            };

            inject_proxy_pairs(
                env_map,
                http.as_deref(),
                https.as_deref(),
                all.as_deref(),
                no_proxy.as_deref(),
            );

            EffectiveProxySummary {
                mode: ProxyMode::Custom,
                source: "custom".to_string(),
                http_proxy: http.as_deref().map(redact_proxy_url),
                https_proxy: https.as_deref().map(redact_proxy_url),
                all_proxy: all.as_deref().map(redact_proxy_url),
                no_proxy,
            }
        }
    }
}

fn inject_proxy_pairs(
    env_map: &mut HashMap<String, String>,
    http: Option<&str>,
    https: Option<&str>,
    all: Option<&str>,
    no_proxy: Option<&str>,
) {
    if let Some(v) = http {
        env_map.insert("HTTP_PROXY".to_string(), v.to_string());
        env_map.insert("http_proxy".to_string(), v.to_string());
    }
    if let Some(v) = https {
        env_map.insert("HTTPS_PROXY".to_string(), v.to_string());
        env_map.insert("https_proxy".to_string(), v.to_string());
    }
    if let Some(v) = all {
        env_map.insert("ALL_PROXY".to_string(), v.to_string());
        env_map.insert("all_proxy".to_string(), v.to_string());
    }
    if let Some(v) = no_proxy {
        env_map.insert("NO_PROXY".to_string(), v.to_string());
        env_map.insert("no_proxy".to_string(), v.to_string());
    }
}

/// Returns true if a path belongs to a CodeMux shell-integration shim directory
/// that must be skipped when resolving real Agent binaries.
pub fn is_shim_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    (lower.contains("codemux") && lower.contains("shell-integration"))
        || lower.contains("shell-integration/bin")
        || lower.contains("shell-integration\\bin")
}

/// Builds a sanitized PATH string that strips CodeMux shell-integration shims and
/// ensures standard macOS/Linux user toolchain directories are present (crucial under launchd).
pub fn build_sanitized_path(current_path: Option<&str>) -> String {
    let mut entries: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !is_shim_path(&p) && !entries.contains(&p) {
            entries.push(p);
        }
    };

    if let Some(raw) = current_path {
        for p in env::split_paths(raw) {
            push_unique(p);
        }
    }

    // Standard non-shim fallback locations
    let home = dirs::home_dir();
    if let Some(h) = &home {
        push_unique(h.join(".local/bin"));
        push_unique(h.join(".opencode/bin"));
        push_unique(h.join(".cargo/bin"));
        push_unique(h.join(".bun/bin"));
    }
    push_unique(PathBuf::from("/opt/homebrew/bin"));
    push_unique(PathBuf::from("/usr/local/bin"));
    push_unique(PathBuf::from("/usr/bin"));
    push_unique(PathBuf::from("/bin"));
    push_unique(PathBuf::from("/usr/sbin"));
    push_unique(PathBuf::from("/sbin"));

    env::join_paths(entries)
        .map(|os| os.to_string_lossy().to_string())
        .unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_string())
}

/// Builds sanitized environment map for launching a child agent process using system proxy mode.
pub fn build_sanitized_env(extra_env: &HashMap<String, String>) -> HashMap<String, String> {
    build_sanitized_env_with_proxy(extra_env, &ProxyConfig::default()).0
}

/// Builds sanitized environment map with explicit Agent proxy policy applied (System / Custom / Direct).
pub fn build_sanitized_env_with_proxy(
    extra_env: &HashMap<String, String>,
    proxy: &ProxyConfig,
) -> (HashMap<String, String>, EffectiveProxySummary) {
    let mut env_map: HashMap<String, String> = env::vars()
        .filter(|(k, _)| {
            !STRIPPED_ENV_VARS
                .iter()
                .any(|strip| strip.eq_ignore_ascii_case(k))
        })
        .collect();

    let current_path = env_map.get("PATH").cloned();
    env_map.insert(
        "PATH".to_string(),
        build_sanitized_path(current_path.as_deref()),
    );

    let detected_sys = if proxy.mode == ProxyMode::System {
        Some(detect_system_proxy())
    } else {
        None
    };
    let proxy_summary = apply_proxy_config_to_env(&mut env_map, proxy, detected_sys.as_ref());

    for (k, v) in extra_env {
        env_map.insert(k.clone(), v.clone());
    }
    (env_map, proxy_summary)
}

#[derive(Debug, Clone)]
pub struct DiscoveredBinary {
    pub path: PathBuf,
    pub skipped_shims: Vec<PathBuf>,
}

/// Checks if a path looks like an executable file (or symlink to an executable).
/// Note: uses `symlink_metadata` fallback if sandbox blocks following a symlink target,
/// while still preferring `metadata` when readable.
fn is_candidate_executable(path: &Path) -> bool {
    if is_shim_path(path) {
        return false;
    }
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                return meta.permissions().mode() & 0o111 != 0;
            }
            #[cfg(not(unix))]
            {
                return true;
            }
        }
        return false;
    }
    // Fallback for symlinks whose targets exist outside restricted read views
    std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Resolves the real binary for an `AgentKind`, respecting overrides and skipping CodeMux shims.
pub fn resolve_agent_binary(
    agent: &AgentKind,
    override_path: Option<&Path>,
    global_overrides: &HashMap<String, String>,
) -> Option<DiscoveredBinary> {
    let raw_path = env::var("PATH").ok();
    resolve_agent_binary_with_path(
        agent,
        override_path,
        global_overrides,
        raw_path.as_deref(),
        dirs::home_dir().as_deref(),
    )
}

pub fn resolve_agent_binary_with_path(
    agent: &AgentKind,
    override_path: Option<&Path>,
    global_overrides: &HashMap<String, String>,
    raw_path: Option<&str>,
    home_dir: Option<&Path>,
) -> Option<DiscoveredBinary> {
    let mut skipped_shims = Vec::new();

    // 1. Explicit per-stage override
    if let Some(p) = override_path
        && !p.as_os_str().is_empty()
    {
        if is_shim_path(p) {
            skipped_shims.push(p.to_path_buf());
        } else if is_candidate_executable(p) || p.exists() {
            return Some(DiscoveredBinary {
                path: p.to_path_buf(),
                skipped_shims,
            });
        }
    }

    // 2. Global settings override
    let key = agent.as_db_str();
    if let Some(ov) = global_overrides.get(&key)
        && !ov.trim().is_empty()
    {
        let p = PathBuf::from(ov.trim());
        if is_shim_path(&p) {
            skipped_shims.push(p);
        } else if is_candidate_executable(&p) || p.exists() {
            return Some(DiscoveredBinary {
                path: p,
                skipped_shims,
            });
        }
    }

    let bin_name = match agent {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Agy => "agy",
        AgentKind::Opencode => "opencode",
        AgentKind::Custom(name) => name.as_str(),
    };

    // Record any shims present in raw PATH for diagnostic transparency
    if let Some(rp) = raw_path {
        for dir in env::split_paths(rp) {
            let candidate = dir.join(bin_name);
            if is_shim_path(&candidate)
                && (candidate.exists() || std::fs::symlink_metadata(&candidate).is_ok())
            {
                skipped_shims.push(candidate);
            }
        }
    }

    // 3. Preferred canonical locations per Section 6.2
    let mut preferred: Vec<PathBuf> = Vec::new();
    match agent {
        AgentKind::Claude => {
            if let Some(h) = home_dir {
                preferred.push(h.join(".local/bin/claude"));
            }
        }
        AgentKind::Codex => {
            preferred.push(PathBuf::from("/opt/homebrew/bin/codex"));
        }
        AgentKind::Agy => {
            if let Some(h) = home_dir {
                preferred.push(h.join(".local/bin/agy"));
            }
        }
        AgentKind::Opencode => {
            preferred.push(PathBuf::from("/opt/homebrew/bin/opencode"));
            if let Some(h) = home_dir {
                preferred.push(h.join(".opencode/bin/opencode"));
            }
        }
        AgentKind::Custom(_) => {}
    }

    for candidate in preferred {
        if is_candidate_executable(&candidate) {
            return Some(DiscoveredBinary {
                path: candidate,
                skipped_shims,
            });
        }
    }

    // 4. Clean PATH lookup
    let sanitized = build_sanitized_path(raw_path);
    for dir in env::split_paths(&sanitized) {
        let candidate = dir.join(bin_name);
        if is_candidate_executable(&candidate) {
            return Some(DiscoveredBinary {
                path: candidate,
                skipped_shims,
            });
        }
    }

    None
}

/// Resolves any named executable (such as `gh` or `git`) skipping CodeMux shims.
pub fn resolve_tool_binary(tool_name: &str) -> Option<PathBuf> {
    let raw_path = env::var("PATH").ok();
    let sanitized = build_sanitized_path(raw_path.as_deref());
    for dir in env::split_paths(&sanitized) {
        let candidate = dir.join(tool_name);
        if is_candidate_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}
