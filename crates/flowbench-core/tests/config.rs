use std::net::TcpListener;

use flowbench_core::*;

#[test]
fn config_priority_is_cli_then_env_then_file_then_default() {
    let default_cfg = BootstrapConfig::default();
    let resolved_default =
        resolve_server_config(&default_cfg, &ServerOverrides::default()).unwrap();
    assert_eq!(resolved_default.host, "127.0.0.1");
    assert_eq!(resolved_default.port, 1024);
    assert!(!resolved_default.requires_auth());

    let file_cfg = BootstrapConfig {
        server: ServerConfig {
            host: "127.0.0.1".to_string(),
            port: 2048,
            auth_token: None,
        },
    };
    let resolved_file = resolve_server_config(&file_cfg, &ServerOverrides::default()).unwrap();
    assert_eq!(resolved_file.port, 2048);

    let env_overrides = ServerOverrides {
        cli_host: None,
        cli_port: None,
        env_host: Some("127.0.0.1".to_string()),
        env_port: Some(3072),
    };
    let resolved_env = resolve_server_config(&file_cfg, &env_overrides).unwrap();
    assert_eq!(resolved_env.port, 3072);

    let cli_overrides = ServerOverrides {
        cli_host: Some("0.0.0.0".to_string()),
        cli_port: Some(4096),
        env_host: Some("127.0.0.1".to_string()),
        env_port: Some(3072),
    };
    let resolved_cli = resolve_server_config(&file_cfg, &cli_overrides).unwrap();
    assert_eq!(resolved_cli.host, "0.0.0.0");
    assert_eq!(resolved_cli.port, 4096);
    assert!(resolved_cli.requires_auth());
    assert!(resolved_cli.auth_token.is_some());
}

#[test]
fn port_validation_rejects_zero_and_privileged_and_conflicts() {
    assert!(validate_port(0, false).is_err());
    assert!(validate_port(80, false).is_err());
    assert!(validate_port(1023, false).is_err());
    assert!(validate_port(1024, false).is_ok());
    assert!(validate_port(65535, false).is_ok());

    // Bind a port and verify check_port_available detects the conflict.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let occupied_port = listener.local_addr().unwrap().port();
    assert!(check_port_available("127.0.0.1", occupied_port).is_err());
    drop(listener);
}

#[test]
fn bootstrap_config_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let cfg = BootstrapConfig {
        server: ServerConfig {
            host: "127.0.0.1".to_string(),
            port: 18080,
            auth_token: Some("secret-tok".to_string()),
        },
    };
    save_bootstrap_config(&cfg_path, &cfg).unwrap();
    let loaded = load_bootstrap_config(&cfg_path).unwrap();
    assert_eq!(loaded, cfg);
}
