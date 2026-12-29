use std::collections::HashMap;
use std::path::Path;

use flowbench_agent::*;
use flowbench_core::{AgentKind, ProxyConfig, ProxyMode};

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn make_exec(path: &Path) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, "#!/bin/sh\necho ok\n").unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }
}

#[test]
fn skips_codemux_shim_and_finds_real_binary() {
    let dir = tempfile::tempdir().unwrap();
    let shim_dir = dir
        .path()
        .join("CodeMux")
        .join("shell-integration")
        .join("bin");
    let real_home = dir.path().join("home");
    let shim_claude = shim_dir.join("claude");
    let real_claude = real_home.join(".local/bin/claude");
    make_exec(&shim_claude);
    make_exec(&real_claude);

    let fake_path = format!("{}:/usr/bin", shim_dir.display());
    let found = resolve_agent_binary_with_path(
        &AgentKind::Claude,
        None,
        &HashMap::new(),
        Some(&fake_path),
        Some(&real_home),
    )
    .unwrap();

    assert_eq!(found.path, real_claude);
    assert!(found.skipped_shims.contains(&shim_claude));
}

#[test]
fn sanitizes_path_and_strips_nested_env_vars() {
    let dirty = "/Users/x/Library/Application Support/CodeMux/shell-integration/bin:/opt/homebrew/bin:/usr/bin";
    let clean = build_sanitized_path(Some(dirty));
    assert!(!clean.to_ascii_lowercase().contains("codemux"));
    assert!(clean.contains("/opt/homebrew/bin"));
}

#[test]
fn parses_macos_scutil_proxy_and_applies_system_custom_and_direct_modes() {
    let sample_scutil = r#"<dictionary> {
  ExceptionsList : <array> {
0 : 192.168.0.0/16
1 : 127.0.0.1
2 : localhost
3 : *.local
  }
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 1
  SOCKSPort : 7891
  SOCKSProxy : 127.0.0.1
}"#;
    let detected = parse_macos_scutil_proxy(sample_scutil);
    assert_eq!(
        detected.http_proxy.as_deref(),
        Some("http://127.0.0.1:7890")
    );
    assert_eq!(
        detected.https_proxy.as_deref(),
        Some("http://127.0.0.1:7890")
    );
    assert_eq!(
        detected.all_proxy.as_deref(),
        Some("socks5://127.0.0.1:7891")
    );
    assert!(detected.no_proxy.as_deref().unwrap().contains("*.local"));

    let mut env_sys = HashMap::new();
    let sum_sys =
        apply_proxy_config_to_env(&mut env_sys, &ProxyConfig::default(), Some(&detected));
    assert_eq!(sum_sys.mode, ProxyMode::System);
    assert_eq!(
        env_sys.get("HTTPS_PROXY").map(String::as_str),
        Some("http://127.0.0.1:7890")
    );
    assert_eq!(
        env_sys.get("https_proxy").map(String::as_str),
        Some("http://127.0.0.1:7890")
    );
    assert_eq!(
        env_sys.get("ALL_PROXY").map(String::as_str),
        Some("socks5://127.0.0.1:7891")
    );
    assert!(env_sys.get("NO_PROXY").unwrap().contains("::1"));

    let sum_direct = apply_proxy_config_to_env(
        &mut env_sys,
        &ProxyConfig {
            mode: ProxyMode::Direct,
            ..Default::default()
        },
        Some(&detected),
    );
    assert_eq!(sum_direct.mode, ProxyMode::Direct);
    for k in PROXY_ENV_KEYS {
        assert!(!env_sys.contains_key(*k));
    }

    let custom_cfg = ProxyConfig {
        mode: ProxyMode::Custom,
        http_proxy: Some("http://alice:supersecret@10.0.0.5:8080".to_string()),
        https_proxy: None,
        all_proxy: Some("socks5h://10.0.0.5:1080".to_string()),
        no_proxy: Some("internal.corp".to_string()),
    };
    assert!(custom_cfg.validate().is_ok());
    let sum_custom = apply_proxy_config_to_env(&mut env_sys, &custom_cfg, Some(&detected));
    assert_eq!(
        env_sys.get("HTTPS_PROXY").map(String::as_str),
        Some("http://alice:supersecret@10.0.0.5:8080")
    );
    assert_eq!(
        sum_custom.https_proxy.as_deref(),
        Some("http://alice:***@10.0.0.5:8080")
    );
    assert!(env_sys.get("NO_PROXY").unwrap().contains("internal.corp"));
    assert!(env_sys.get("NO_PROXY").unwrap().contains("127.0.0.1"));
}
