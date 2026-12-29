use std::fs;
use std::path::PathBuf;
use std::process::Command;

use flowbench_core::FlowBenchPaths;
use flowbench_service::*;

#[test]
fn generates_valid_launchd_plist_systemd_and_windows_units() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    let spec = ServiceSpec {
        daemon_binary: PathBuf::from("/usr/local/bin/flowbenchd"),
        paths,
        custom_home: Some(dir.path().to_path_buf()),
        sanitized_path: "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_string(),
    };

    let plist = render_launchd_plist(&spec);
    assert!(plist.contains("dev.flowbench.flowbenchd"));
    assert!(plist.contains("<string>Aqua</string>"));
    assert!(plist.contains("<key>RunAtLoad</key>"));
    assert!(plist.contains("<key>SuccessfulExit</key>"));
    assert!(!plist.to_ascii_lowercase().contains("codemux"));

    let plist_path = dir.path().join("dev.flowbench.flowbenchd.plist");
    fs::write(&plist_path, &plist).unwrap();

    #[cfg(target_os = "macos")]
    {
        let out = Command::new("plutil")
            .args(["-lint", &plist_path.to_string_lossy()])
            .output()
            .expect("run plutil -lint");
        assert!(
            out.status.success(),
            "plutil -lint failed: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let unit = render_systemd_unit(&spec);
    assert!(unit.contains("Restart=on-failure"));
    assert!(unit.contains("WantedBy=default.target"));

    let vbs = render_windows_startup_script(&spec);
    assert!(vbs.contains("WScript.Shell"));
}

#[test]
fn renders_safe_macos_notification_script() {
    let script = render_macos_notification_script(
        "FlowBench · \"警告\"",
        Some("octocat/demo #42"),
        "第一行\n第二行 \"测试\" \\path",
    );
    assert!(script.contains("with title \"FlowBench · \\\"警告\\\"\""));
    assert!(script.contains("subtitle \"octocat/demo #42\""));
    assert!(script.contains("display notification \"第一行 第二行 \\\"测试\\\" \\\\path\""));
    assert!(!script.contains('\n'));
}

#[test]
fn set_autostart_toggles_service_file_idempotently() {
    let dir = tempfile::tempdir().unwrap();
    let paths = FlowBenchPaths::resolve(Some(dir.path()));
    let spec = ServiceSpec {
        daemon_binary: PathBuf::from("/usr/local/bin/flowbenchd"),
        paths,
        custom_home: Some(dir.path().to_path_buf()),
        sanitized_path: "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".to_string(),
    };
    let service_file = dir
        .path()
        .join("autostart")
        .join("dev.flowbench.flowbenchd.plist");

    let initial = service_status_at(&spec, Some(&service_file)).unwrap();
    assert!(!initial.installed);
    assert!(!initial.autostart_enabled);
    assert_eq!(initial.service_file, service_file.to_string_lossy());

    let enabled = set_autostart_at(&spec, true, Some(&service_file)).unwrap();
    assert!(enabled.installed);
    assert!(enabled.autostart_enabled);
    assert!(service_file.exists());
    let written = fs::read_to_string(&service_file).unwrap();
    assert!(written.contains("/usr/local/bin/flowbenchd"));

    #[cfg(target_os = "macos")]
    {
        let out = Command::new("plutil")
            .args(["-lint", &service_file.to_string_lossy()])
            .output()
            .expect("run plutil -lint");
        assert!(out.status.success());
    }

    let disabled = set_autostart_at(&spec, false, Some(&service_file)).unwrap();
    assert!(!disabled.installed);
    assert!(!disabled.autostart_enabled);
    assert!(!service_file.exists());

    // Disabling again when already absent stays idempotent.
    let disabled_again = set_autostart_at(&spec, false, Some(&service_file)).unwrap();
    assert!(!disabled_again.autostart_enabled);
    assert!(!service_file.exists());

    // Re-enabling recreates the service definition cleanly.
    let reenabled = set_autostart_at(&spec, true, Some(&service_file)).unwrap();
    assert!(reenabled.installed);
    assert!(reenabled.autostart_enabled);
    assert!(service_file.exists());
}
