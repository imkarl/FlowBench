use flowbench_core::WorkItemStatus;
use flowbench_store::WorkItemFilter;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::AppState;

/// Pure-Rust view model rendered into the macOS status bar menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraySnapshotData {
    pub status_line: String,
    pub detail_line: String,
    pub toggle_label: String,
    pub badge_title: String,
    pub scheduler_paused: bool,
    pub toggle_confirm_title: String,
    pub toggle_confirm_message: String,
    pub toggle_confirm_button: String,
}

/// Computes the live status summary shown in the status bar menu and icon badge.
pub fn build_tray_snapshot(state: &AppState) -> TraySnapshotData {
    let cfg = state.current_server_config();
    let scheduler_paused = state.store.is_scheduler_paused().unwrap_or(false);
    let items = state
        .store
        .list_work_items(&WorkItemFilter::default())
        .unwrap_or_default();

    let running = items.iter().filter(|i| i.status.is_running()).count();
    let pausable = items.iter().filter(|i| i.status.is_pausable()).count();
    let resumable = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::PausedByUser)
        .count();
    let blockers = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::PausedForDecision)
        .count();
    let approval = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::AwaitingApproval)
        .count();
    let waiting_external = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::WaitingExternal)
        .count();
    let external_handling = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::ExternalHandling)
        .count();
    let waiting_quota = items
        .iter()
        .filter(|i| i.status == WorkItemStatus::WaitingQuota)
        .count();

    let status_line = if scheduler_paused {
        "FlowBench · 调度已冻结".to_string()
    } else if blockers > 0 {
        format!("FlowBench · {blockers} 项待决策")
    } else if running > 0 {
        format!("FlowBench · {running} 项运行中")
    } else {
        "FlowBench · 运行中".to_string()
    };

    let addr = format!("{}:{}", cfg.host, cfg.port);
    let mut parts = vec![addr];
    if running > 0 {
        parts.push(format!("运行中 {running}"));
    }
    if blockers > 0 {
        parts.push(format!("待决策 {blockers}"));
    }
    if approval > 0 {
        parts.push(format!("待交付 {approval}"));
    }
    if waiting_external > 0 {
        parts.push(format!("等待回复 {waiting_external}"));
    }
    if external_handling > 0 {
        parts.push(format!("待转交 {external_handling}"));
    }
    if waiting_quota > 0 {
        parts.push(format!("等待限额 {waiting_quota}"));
    }
    if parts.len() == 1 {
        if items.is_empty() {
            parts.push("空闲".to_string());
        } else {
            parts.push(format!("空闲 · 共 {} 项", items.len()));
        }
    }
    let detail_line = parts.join(" · ");

    let (toggle_label, toggle_confirm_title, toggle_confirm_message, toggle_confirm_button) =
        if scheduler_paused {
            let title = if resumable > 0 {
                format!("恢复调度和 {resumable} 项已暂停任务？")
            } else {
                "恢复全部调度？".to_string()
            };
            let message = if resumable > 0 {
                format!(
                    "全局调度会重新开启，{resumable} 项手动暂停的任务会重新排队继续执行。待决策和等待外部回复的任务不会自动恢复。"
                )
            } else {
                "全局调度会重新开启，排队中和后续新增的任务会自动开始处理。待决策和等待外部回复的任务不会自动恢复。"
                    .to_string()
            };
            (
                "恢复全部调度…".to_string(),
                title,
                message,
                "全部恢复".to_string(),
            )
        } else {
            let title = if pausable > 0 {
                format!("暂停调度和 {pausable} 项任务？")
            } else {
                "暂停全部调度？".to_string()
            };
            let message = if pausable > 0 {
                "运行中的 Agent 会停止，进行中和排队中的任务会进入暂停状态，新任务不会再自动启动。待决策任务不受影响，之后可随时恢复。"
                    .to_string()
            } else {
                "全局调度会暂停，之后新进入的任务会停在排队状态，直到你恢复调度。待决策任务不受影响。"
                    .to_string()
            };
            (
                "暂停全部调度…".to_string(),
                title,
                message,
                "全部暂停".to_string(),
            )
        };

    let badge_title = if blockers > 0 {
        format!(" {blockers}")
    } else {
        String::new()
    };

    TraySnapshotData {
        status_line,
        detail_line,
        toggle_label,
        badge_title,
        scheduler_paused,
        toggle_confirm_title,
        toggle_confirm_message,
        toggle_confirm_button,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CString, c_char, c_void};
    use std::process::Command;

    use flowbench_service::open_browser_url;
    use tokio::runtime::Handle;
    use tokio::sync::watch;
    use tracing::{info, warn};

    use super::{TraySnapshotData, build_tray_snapshot};
    use crate::AppState;

    pub const ICON_1X: &[u8] = include_bytes!("../assets/menubar-template.png");
    pub const ICON_2X: &[u8] = include_bytes!("../assets/menubar-template@2x.png");
    pub const ICON_3X: &[u8] = include_bytes!("../assets/menubar-template@3x.png");

    const ACTION_OPEN_CONSOLE: i32 = 1;
    const ACTION_COPY_URL: i32 = 2;
    const ACTION_PAUSE_ALL: i32 = 3;
    const ACTION_RESUME_ALL: i32 = 4;
    const ACTION_OPEN_LOG: i32 = 5;
    const ACTION_QUIT: i32 = 6;

    #[repr(C)]
    struct FlowBenchTraySnapshot {
        status_line: [c_char; 160],
        detail_line: [c_char; 224],
        toggle_label: [c_char; 80],
        badge_title: [c_char; 24],
        scheduler_paused: u8,
        toggle_confirm_title: [c_char; 160],
        toggle_confirm_message: [c_char; 384],
        toggle_confirm_button: [c_char; 64],
    }

    type SnapshotFn = extern "C" fn(*mut c_void, *mut FlowBenchTraySnapshot);
    type ActionFn = extern "C" fn(*mut c_void, i32);

    unsafe extern "C" {
        fn flowbench_macos_has_gui_session() -> bool;
        fn flowbench_macos_tray_run(
            icon_1x: *const u8,
            icon_1x_len: usize,
            icon_2x: *const u8,
            icon_2x_len: usize,
            icon_3x: *const u8,
            icon_3x_len: usize,
            ctx: *mut c_void,
            snapshot_cb: SnapshotFn,
            action_cb: ActionFn,
        );
        fn flowbench_macos_tray_update_badge(badge_utf8: *const c_char);
        fn flowbench_macos_tray_copy_to_clipboard(text_utf8: *const c_char);
        fn flowbench_macos_tray_stop();
    }

    struct TrayContext {
        state: AppState,
        rt: Handle,
        shutdown_tx: watch::Sender<bool>,
    }

    fn write_c_buf<const N: usize>(buf: &mut [c_char; N], value: &str) {
        buf.fill(0);
        let max_bytes = N.saturating_sub(1);
        let mut end = value.len().min(max_bytes);
        while end > 0 && !value.is_char_boundary(end) {
            end -= 1;
        }
        for (dst, &src) in buf.iter_mut().zip(value.as_bytes()[..end].iter()) {
            *dst = src as c_char;
        }
    }

    fn fill_snapshot(out: &mut FlowBenchTraySnapshot, data: &TraySnapshotData) {
        write_c_buf(&mut out.status_line, &data.status_line);
        write_c_buf(&mut out.detail_line, &data.detail_line);
        write_c_buf(&mut out.toggle_label, &data.toggle_label);
        write_c_buf(&mut out.badge_title, &data.badge_title);
        out.scheduler_paused = u8::from(data.scheduler_paused);
        write_c_buf(&mut out.toggle_confirm_title, &data.toggle_confirm_title);
        write_c_buf(&mut out.toggle_confirm_message, &data.toggle_confirm_message);
        write_c_buf(&mut out.toggle_confirm_button, &data.toggle_confirm_button);
    }

    extern "C" fn on_snapshot(raw_ctx: *mut c_void, out: *mut FlowBenchTraySnapshot) {
        if raw_ctx.is_null() || out.is_null() {
            return;
        }
        let ctx = unsafe { &*(raw_ctx as *const TrayContext) };
        let data = build_tray_snapshot(&ctx.state);
        let out_ref = unsafe { &mut *out };
        fill_snapshot(out_ref, &data);
    }

    extern "C" fn on_action(raw_ctx: *mut c_void, action: i32) {
        if raw_ctx.is_null() {
            return;
        }
        let ctx = unsafe { &*(raw_ctx as *const TrayContext) };
        match action {
            ACTION_OPEN_CONSOLE => {
                let url = ctx.state.current_server_config().base_url();
                info!(url = %url, "Tray action: open console");
                if let Err(err) = open_browser_url(&url) {
                    warn!(error = %err, url = %url, "failed to open console URL from status bar");
                }
            }
            ACTION_COPY_URL => {
                let url = ctx.state.current_server_config().base_url();
                info!(url = %url, "Tray action: copy console URL");
                if let Ok(cstr) = CString::new(url) {
                    unsafe { flowbench_macos_tray_copy_to_clipboard(cstr.as_ptr()) };
                }
            }
            ACTION_PAUSE_ALL => {
                let state = ctx.state.clone();
                ctx.rt.spawn(async move {
                    info!("Tray action: pause all scheduler tasks");
                    if let Err(err) = state.orchestrator.pause_all().await {
                        warn!(error = %err, "failed to pause all from status bar");
                    }
                    update_badge(&build_tray_snapshot(&state).badge_title);
                });
            }
            ACTION_RESUME_ALL => {
                let state = ctx.state.clone();
                ctx.rt.spawn(async move {
                    info!("Tray action: resume all scheduler tasks");
                    if let Err(err) = state.orchestrator.resume_all().await {
                        warn!(error = %err, "failed to resume all from status bar");
                    }
                    update_badge(&build_tray_snapshot(&state).badge_title);
                });
            }
            ACTION_OPEN_LOG => {
                let log_file = ctx.state.paths.logs_dir.join("daemon.log");
                let target = if log_file.exists() {
                    log_file
                } else {
                    let _ = std::fs::create_dir_all(&ctx.state.paths.logs_dir);
                    ctx.state.paths.logs_dir.clone()
                };
                info!(path = %target.display(), "Tray action: open daemon log");
                if let Err(err) = Command::new("open").arg(&target).spawn() {
                    warn!(error = %err, path = %target.display(), "failed to open daemon log");
                }
            }
            ACTION_QUIT => {
                info!("Tray action: quit FlowBench daemon");
                let _ = ctx.shutdown_tx.send(true);
                stop_tray();
            }
            _ => {}
        }
    }

    pub fn should_enable_tray(no_tray_flag: bool) -> bool {
        if no_tray_flag {
            return false;
        }
        unsafe { flowbench_macos_has_gui_session() }
    }

    pub fn update_badge(badge: &str) {
        if let Ok(cstr) = CString::new(badge) {
            unsafe { flowbench_macos_tray_update_badge(cstr.as_ptr()) };
        }
    }

    pub fn stop_tray() {
        unsafe { flowbench_macos_tray_stop() };
    }

    pub fn spawn_badge_sync_task(state: AppState, rt: &Handle, mut shutdown_rx: watch::Receiver<bool>) {
        rt.spawn(async move {
            let mut events = state.orchestrator.subscribe_events();
            let mut last_badge = build_tray_snapshot(&state).badge_title;
            update_badge(&last_badge);

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    evt = events.recv() => {
                        match evt {
                            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                                let next = build_tray_snapshot(&state).badge_title;
                                if next != last_badge {
                                    update_badge(&next);
                                    last_badge = next;
                                }
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
    }

    pub fn run_tray_on_main_thread(
        state: AppState,
        rt: Handle,
        shutdown_tx: watch::Sender<bool>,
    ) {
        let ctx = Box::new(TrayContext {
            state,
            rt,
            shutdown_tx,
        });
        let raw_ctx = Box::into_raw(ctx) as *mut c_void;
        unsafe {
            flowbench_macos_tray_run(
                ICON_1X.as_ptr(),
                ICON_1X.len(),
                ICON_2X.as_ptr(),
                ICON_2X.len(),
                ICON_3X.as_ptr(),
                ICON_3X.len(),
                raw_ctx,
                on_snapshot,
                on_action,
            );
            drop(Box::from_raw(raw_ctx as *mut TrayContext));
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod macos {
    use tokio::runtime::Handle;
    use tokio::sync::watch;

    use crate::AppState;

    pub fn should_enable_tray(_no_tray_flag: bool) -> bool {
        false
    }

    pub fn stop_tray() {}

    pub fn spawn_badge_sync_task(
        _state: AppState,
        _rt: &Handle,
        _shutdown_rx: watch::Receiver<bool>,
    ) {
    }

    pub fn run_tray_on_main_thread(
        _state: AppState,
        _rt: Handle,
        _shutdown_tx: watch::Sender<bool>,
    ) {
    }
}

pub fn should_enable_tray(no_tray_flag: bool) -> bool {
    macos::should_enable_tray(no_tray_flag)
}

pub fn stop_tray() {
    macos::stop_tray();
}

pub fn spawn_badge_sync_task(state: AppState, rt: &Handle, shutdown_rx: watch::Receiver<bool>) {
    macos::spawn_badge_sync_task(state, rt, shutdown_rx);
}

pub fn run_tray_on_main_thread(state: AppState, rt: Handle, shutdown_tx: watch::Sender<bool>) {
    macos::run_tray_on_main_thread(state, rt, shutdown_tx);
}
