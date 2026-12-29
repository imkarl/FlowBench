use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use flowbench_agent::build_sanitized_path;
use flowbench_core::FlowBenchPaths;
use serde::{Deserialize, Serialize};

pub const LAUNCHD_LABEL: &str = "dev.flowbench.flowbenchd";
pub const SYSTEMD_UNIT_NAME: &str = "flowbenchd.service";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceStatus {
    pub platform: String,
    pub label: String,
    pub installed: bool,
    pub running: bool,
    pub autostart_enabled: bool,
    pub service_file: String,
    pub log_file: String,
    pub daemon_binary: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ServiceSpec {
    pub daemon_binary: PathBuf,
    pub paths: FlowBenchPaths,
    pub custom_home: Option<PathBuf>,
    pub sanitized_path: String,
}

impl ServiceSpec {
    pub fn discover(custom_home: Option<&Path>, daemon_override: Option<&Path>) -> Self {
        let paths = FlowBenchPaths::resolve(custom_home);
        let daemon_binary = daemon_override
            .map(Path::to_path_buf)
            .unwrap_or_else(resolve_daemon_binary);
        let sanitized_path = capture_login_sanitized_path();
        Self {
            daemon_binary,
            paths,
            custom_home: custom_home.map(Path::to_path_buf),
            sanitized_path,
        }
    }
}

/// Locates `flowbenchd` next to the current executable first, then via clean PATH.
pub fn resolve_daemon_binary() -> PathBuf {
    if let Ok(exe) = env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(if cfg!(windows) {
            "flowbenchd.exe"
        } else {
            "flowbenchd"
        });
        if sibling.exists() {
            return sibling;
        }
    }
    flowbench_agent::resolve_tool_binary("flowbenchd")
        .unwrap_or_else(|| PathBuf::from("flowbenchd"))
}

/// Captures a clean PATH suitable for launchd / systemd without CodeMux shell-integration shims.
pub fn capture_login_sanitized_path() -> String {
    let current = env::var("PATH").ok();
    build_sanitized_path(current.as_deref())
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Renders the macOS user-level LaunchAgent plist (`dev.flowbench.flowbenchd.plist`).
pub fn render_launchd_plist(spec: &ServiceSpec) -> String {
    let mut prog_args = vec![format!(
        "        <string>{}</string>",
        xml_escape(&spec.daemon_binary.to_string_lossy())
    )];
    if let Some(home) = &spec.custom_home {
        prog_args.push("        <string>--home</string>".to_string());
        prog_args.push(format!(
            "        <string>{}</string>",
            xml_escape(&home.to_string_lossy())
        ));
    }

    let mut env_entries = vec![format!(
        "        <key>PATH</key>\n        <string>{}</string>",
        xml_escape(&spec.sanitized_path)
    )];
    if let Some(home) = &spec.custom_home {
        env_entries.push(format!(
            "        <key>FLOWBENCH_HOME</key>\n        <string>{}</string>",
            xml_escape(&home.to_string_lossy())
        ));
    }

    let log_file = spec.paths.logs_dir.join("daemon.log");
    let log_str = xml_escape(&log_file.to_string_lossy());

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{label}</string>
    <key>ProgramArguments</key>
    <array>
{args}
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <dict>
        <key>SuccessfulExit</key>
        <false/>
    </dict>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>EnvironmentVariables</key>
    <dict>
{envs}
    </dict>
    <key>StandardOutPath</key>
    <string>{log}</string>
    <key>StandardErrorPath</key>
    <string>{log}</string>
</dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        args = prog_args.join("\n"),
        envs = env_entries.join("\n"),
        log = log_str
    )
}

/// Renders the Linux `systemd --user` unit file (`flowbenchd.service`).
pub fn render_systemd_unit(spec: &ServiceSpec) -> String {
    let exec_start = match &spec.custom_home {
        Some(h) => format!(
            "\"{}\" --home \"{}\"",
            spec.daemon_binary.display(),
            h.display()
        ),
        None => format!("\"{}\"", spec.daemon_binary.display()),
    };
    let mut env_lines = format!("Environment=\"PATH={}\"", spec.sanitized_path);
    if let Some(h) = &spec.custom_home {
        env_lines.push_str(&format!("\nEnvironment=\"FLOWBENCH_HOME={}\"", h.display()));
    }
    format!(
        "[Unit]\nDescription=FlowBench Local Multi-Agent Engineering Workbench Daemon\nAfter=network-online.target\n\n[Service]\nType=simple\nExecStart={exec_start}\nRestart=on-failure\nRestartSec=3\n{env_lines}\n\n[Install]\nWantedBy=default.target\n"
    )
}

/// Renders a Windows background startup command wrapper.
pub fn render_windows_startup_script(spec: &ServiceSpec) -> String {
    let mut cmd = format!("\"{}\"", spec.daemon_binary.display());
    if let Some(h) = &spec.custom_home {
        cmd.push_str(&format!(" --home \"{}\"", h.display()));
    }
    format!("Set WshShell = CreateObject(\"WScript.Shell\")\r\nWshShell.Run {cmd}, 0, False\r\n")
}

pub fn default_service_file_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"))
    }
    #[cfg(target_os = "linux")]
    {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from(".config"))
            .join("systemd")
            .join("user")
            .join(SYSTEMD_UNIT_NAME)
    }
    #[cfg(target_os = "windows")]
    {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join("FlowBench.vbs")
    }
}

/// Writes the service definition file to `target_file` (or platform default if None).
pub fn write_service_file(spec: &ServiceSpec, target_file: Option<&Path>) -> Result<PathBuf> {
    spec.paths.ensure_dirs()?;
    let dest = target_file
        .map(Path::to_path_buf)
        .unwrap_or_else(default_service_file_path);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    #[cfg(target_os = "macos")]
    let content = render_launchd_plist(spec);
    #[cfg(target_os = "linux")]
    let content = render_systemd_unit(spec);
    #[cfg(target_os = "windows")]
    let content = render_windows_startup_script(spec);

    fs::write(&dest, content)
        .with_context(|| format!("failed to write service file {}", dest.display()))?;
    Ok(dest)
}

/// Toggles OS login autostart without starting, stopping, or restarting the running daemon.
pub fn set_autostart(spec: &ServiceSpec, enabled: bool) -> Result<ServiceStatus> {
    set_autostart_at(spec, enabled, None)
}

/// Like [`set_autostart`], but targets `target_file` when provided (useful for isolated tests).
pub fn set_autostart_at(
    spec: &ServiceSpec,
    enabled: bool,
    target_file: Option<&Path>,
) -> Result<ServiceStatus> {
    let dest = target_file
        .map(Path::to_path_buf)
        .unwrap_or_else(default_service_file_path);

    if enabled {
        write_service_file(spec, Some(&dest))?;

        #[cfg(target_os = "linux")]
        if target_file.is_none() {
            let _ = Command::new("systemctl")
                .args(["--user", "daemon-reload"])
                .output();
            let out = Command::new("systemctl")
                .args(["--user", "enable", SYSTEMD_UNIT_NAME])
                .output()
                .context("failed to run systemctl enable")?;
            if !out.status.success() {
                return Err(anyhow!(
                    "systemctl enable failed: {}",
                    String::from_utf8_lossy(&out.stderr)
                ));
            }
        }
    } else {
        #[cfg(target_os = "linux")]
        if target_file.is_none() {
            if dest.exists() {
                let out = Command::new("systemctl")
                    .args(["--user", "disable", SYSTEMD_UNIT_NAME])
                    .output()
                    .context("failed to run systemctl disable")?;
                if !out.status.success() {
                    return Err(anyhow!(
                        "systemctl disable failed: {}",
                        String::from_utf8_lossy(&out.stderr)
                    ));
                }
            }
        } else if dest.exists() {
            fs::remove_file(&dest)
                .with_context(|| format!("failed to remove service file {}", dest.display()))?;
        }

        #[cfg(not(target_os = "linux"))]
        if dest.exists() {
            fs::remove_file(&dest)
                .with_context(|| format!("failed to remove service file {}", dest.display()))?;
        }
    }

    service_status_at(spec, target_file)
}

pub fn install_service(spec: &ServiceSpec) -> Result<ServiceStatus> {
    let dest = write_service_file(spec, None)?;

    #[cfg(target_os = "macos")]
    {
        let uid = unsafe { libc_uid() };
        let domain = format!("gui/{uid}");
        let service_target = format!("{domain}/{LAUNCHD_LABEL}");
        let _ = Command::new("launchctl")
            .args(["bootout", &service_target])
            .output();
        let out = Command::new("launchctl")
            .args(["bootstrap", &domain, &dest.to_string_lossy()])
            .output()
            .context("failed to run launchctl bootstrap")?;
        if !out.status.success() {
            return Err(anyhow!(
                "launchctl bootstrap failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        let _ = Command::new("launchctl")
            .args(["kickstart", "-k", &service_target])
            .output();
    }

    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output();
        let out = Command::new("systemctl")
            .args(["--user", "enable", "--now", SYSTEMD_UNIT_NAME])
            .output()
            .context("failed to run systemctl enable --now")?;
        if !out.status.success() {
            return Err(anyhow!(
                "systemctl enable failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("wscript").arg(&dest).spawn();
    }

    service_status(spec)
}

pub fn uninstall_service(spec: &ServiceSpec) -> Result<ServiceStatus> {
    let dest = default_service_file_path();

    #[cfg(target_os = "macos")]
    {
        if dest.exists() {
            fs::remove_file(&dest)?;
        }
        let uid = unsafe { libc_uid() };
        let service_target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        let _ = Command::new("launchctl")
            .args(["bootout", &service_target])
            .output();
    }

    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", SYSTEMD_UNIT_NAME])
            .output();
        if dest.exists() {
            fs::remove_file(&dest)?;
        }
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .output();
    }

    #[cfg(target_os = "windows")]
    {
        if dest.exists() {
            fs::remove_file(&dest)?;
        }
    }

    service_status(spec)
}

pub fn start_service(spec: &ServiceSpec) -> Result<ServiceStatus> {
    #[cfg(target_os = "macos")]
    {
        let dest = default_service_file_path();
        if !dest.exists() {
            return install_service(spec);
        }
        let uid = unsafe { libc_uid() };
        let domain = format!("gui/{uid}");
        let service_target = format!("{domain}/{LAUNCHD_LABEL}");
        let _ = Command::new("launchctl")
            .args(["bootstrap", &domain, &dest.to_string_lossy()])
            .output();
        let out = Command::new("launchctl")
            .args(["kickstart", "-k", &service_target])
            .output()
            .context("launchctl kickstart failed")?;
        if !out.status.success() {
            return Err(anyhow!(
                "launchctl start failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    #[cfg(target_os = "linux")]
    {
        let out = Command::new("systemctl")
            .args(["--user", "start", SYSTEMD_UNIT_NAME])
            .output()?;
        if !out.status.success() {
            return Err(anyhow!(
                "systemctl start failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }

    service_status(spec)
}

pub fn stop_service(spec: &ServiceSpec) -> Result<ServiceStatus> {
    #[cfg(target_os = "macos")]
    {
        let uid = unsafe { libc_uid() };
        let service_target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        let _ = Command::new("launchctl")
            .args(["bootout", &service_target])
            .output();
    }

    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", SYSTEMD_UNIT_NAME])
            .output();
    }

    service_status(spec)
}

pub fn restart_service(spec: &ServiceSpec) -> Result<ServiceStatus> {
    #[cfg(target_os = "macos")]
    {
        let dest = default_service_file_path();
        if !dest.exists() {
            return Err(anyhow!(
                "LaunchAgent is not installed; run `flowbench service install` first"
            ));
        }
        let uid = unsafe { libc_uid() };
        let service_target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        let out = Command::new("launchctl")
            .args(["kickstart", "-k", &service_target])
            .output()
            .context("launchctl kickstart failed")?;
        if !out.status.success() {
            return start_service(spec);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let _ = Command::new("systemctl")
            .args(["--user", "restart", SYSTEMD_UNIT_NAME])
            .output();
    }

    service_status(spec)
}

pub fn service_status(spec: &ServiceSpec) -> Result<ServiceStatus> {
    service_status_at(spec, None)
}

pub fn service_status_at(
    spec: &ServiceSpec,
    target_file: Option<&Path>,
) -> Result<ServiceStatus> {
    let service_file = target_file
        .map(Path::to_path_buf)
        .unwrap_or_else(default_service_file_path);
    let installed = service_file.exists();
    let log_file = spec.paths.logs_dir.join("daemon.log");

    #[cfg(target_os = "macos")]
    let (running, detail, autostart_enabled) = if target_file.is_some() {
        (false, None, installed)
    } else {
        let uid = unsafe { libc_uid() };
        let service_target = format!("gui/{uid}/{LAUNCHD_LABEL}");
        let (running, detail) = match Command::new("launchctl")
            .args(["print", &service_target])
            .output()
        {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                let is_running = text.contains("state = running") || text.contains("pid = ");
                (
                    is_running,
                    Some(
                        text.lines()
                            .filter(|l| l.contains("state =") || l.contains("pid ="))
                            .map(str::trim)
                            .collect::<Vec<_>>()
                            .join(", "),
                    ),
                )
            }
            _ => (false, None),
        };
        (running, detail, installed)
    };

    #[cfg(target_os = "linux")]
    let (running, detail, autostart_enabled) = if target_file.is_some() {
        (false, None, installed)
    } else {
        let (running, detail) = match Command::new("systemctl")
            .args(["--user", "is-active", SYSTEMD_UNIT_NAME])
            .output()
        {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                (out.status.success() && text == "active", Some(text))
            }
            Err(_) => (false, None),
        };
        let autostart_enabled = if installed {
            match Command::new("systemctl")
                .args(["--user", "is-enabled", SYSTEMD_UNIT_NAME])
                .output()
            {
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    out.status.success() && matches!(text.as_str(), "enabled" | "enabled-runtime")
                }
                Err(_) => false,
            }
        } else {
            false
        };
        (running, detail, autostart_enabled)
    };

    #[cfg(target_os = "windows")]
    let (running, detail, autostart_enabled) = (false, None, installed);

    Ok(ServiceStatus {
        platform: env::consts::OS.to_string(),
        label: LAUNCHD_LABEL.to_string(),
        installed,
        running,
        autostart_enabled,
        service_file: service_file.to_string_lossy().to_string(),
        log_file: log_file.to_string_lossy().to_string(),
        daemon_binary: spec.daemon_binary.to_string_lossy().to_string(),
        detail,
    })
}

/// Opens a local terminal window and executes the given resume command safely.
pub fn open_terminal_with_command(command: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let escaped = command.replace('\\', "\\\\").replace('"', "\\\"");
        let script =
            format!("tell application \"Terminal\"\nactivate\ndo script \"{escaped}\"\nend tell");
        let out = Command::new("osascript")
            .args(["-e", &script])
            .output()
            .context("failed to launch macOS Terminal via osascript")?;
        if !out.status.success() {
            return Err(anyhow!(
                "osascript failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        for (term, flag) in [
            ("x-terminal-emulator", "-e"),
            ("gnome-terminal", "--"),
            ("konsole", "-e"),
        ] {
            if Command::new(term)
                .args([flag, "sh", "-lc", command])
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
        }
        Err(anyhow!("no supported terminal emulator found on PATH"))
    }

    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "cmd", "/K", command])
            .spawn()
            .context("failed to launch Windows cmd")?;
        Ok(())
    }
}

pub fn open_browser_url(url: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .spawn()
            .context("failed to run macOS open")?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .context("failed to run xdg-open")?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .context("failed to open browser")?;
        Ok(())
    }
}

fn escape_applescript_string(input: &str) -> String {
    input
        .replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Renders a safe macOS AppleScript command to display a native desktop notification.
pub fn render_macos_notification_script(
    title: &str,
    subtitle: Option<&str>,
    body: &str,
) -> String {
    let body_esc = escape_applescript_string(body);
    let title_esc = escape_applescript_string(title);
    match subtitle.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => {
            let sub_esc = escape_applescript_string(sub);
            format!(
                "display notification \"{body_esc}\" with title \"{title_esc}\" subtitle \"{sub_esc}\""
            )
        }
        None => format!("display notification \"{body_esc}\" with title \"{title_esc}\""),
    }
}

/// Dispatches a native OS desktop notification (best-effort, non-blocking).
pub fn send_desktop_notification(title: &str, subtitle: Option<&str>, body: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let script = render_macos_notification_script(title, subtitle, body);
        Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .context("failed to dispatch macOS desktop notification via osascript")?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    {
        let summary = match subtitle.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sub) => format!("{title} · {sub}"),
            None => title.to_string(),
        };
        Command::new("notify-send")
            .args(["--app-name=FlowBench", &summary, body])
            .spawn()
            .context("failed to dispatch Linux desktop notification via notify-send")?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        let msg_title = title.replace('\'', "''");
        let msg_body = match subtitle.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sub) => format!("{sub}: {body}").replace('\'', "''"),
            None => body.replace('\'', "''"),
        };
        let ps = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $n = New-Object System.Windows.Forms.NotifyIcon; $n.Icon = [System.Drawing.SystemIcons]::Information; $n.Visible = $true; $n.ShowBalloonTip(5000, '{msg_title}', '{msg_body}', [System.Windows.Forms.ToolTipIcon]::Info)"
        );
        Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .spawn()
            .context("failed to dispatch Windows desktop notification")?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
unsafe fn libc_uid() -> u32 {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    unsafe { getuid() }
}
