use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use flowbench_core::{
    BootstrapConfig, FlowBenchPaths, ServerOverrides, load_bootstrap_config, resolve_server_config,
    save_bootstrap_config,
};
use flowbench_github::GitHubClient;
use flowbench_orchestrator::Orchestrator;
use flowbench_service::send_desktop_notification;
use flowbench_store::Store;
use flowbenchd::{AppState, build_router, tray};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing::{error, info, warn};

#[derive(Debug, Parser)]
#[command(
    name = "flowbenchd",
    version,
    about = "FlowBench (流工台) local multi-agent automation daemon"
)]
struct Args {
    /// Listen host override (highest priority)
    #[arg(long)]
    host: Option<String>,
    /// Listen port override (highest priority, 1024..=65535)
    #[arg(long)]
    port: Option<u16>,
    /// Custom FlowBench home directory (overrides FLOWBENCH_HOME)
    #[arg(long)]
    home: Option<PathBuf>,
    /// Optional GitHub API base URL override (useful for enterprise or testing)
    #[arg(long, env = "FLOWBENCH_GITHUB_API_BASE")]
    github_api_base: Option<String>,
    /// Disable the macOS top status bar item (headless mode)
    #[arg(long, env = "FLOWBENCH_NO_TRAY")]
    no_tray: bool,
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "flowbenchd=info,flowbench_orchestrator=info".into()),
        )
        .init();

    let args = Args::parse();
    let paths = FlowBenchPaths::resolve(args.home.as_deref());
    paths
        .ensure_dirs()
        .context("failed to create FlowBench directories")?;

    let bootstrap = load_bootstrap_config(&paths.config_file)?;
    let overrides = ServerOverrides::from_cli_and_env(args.host, args.port);
    let mut server_cfg = resolve_server_config(&bootstrap, &overrides)?;

    // Ensure config.toml exists on first launch (also persists auto-generated auth_token if 0.0.0.0)
    if !paths.config_file.exists() || server_cfg.auth_token != bootstrap.server.auth_token {
        let _ = save_bootstrap_config(
            &paths.config_file,
            &BootstrapConfig {
                server: server_cfg.clone(),
            },
        );
    }

    let store = Store::open(&paths.db_file).context("failed to open SQLite WAL database")?;
    let github = match args.github_api_base {
        Some(base) => GitHubClient::new(base),
        None => GitHubClient::default(),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("failed to build Tokio runtime")?;

    let (state, mut rebind_rx, initial_listener) = rt.block_on(async {
        let orchestrator = Orchestrator::new(store.clone(), paths.clone(), github)
            .with_desktop_notifier(|notif| {
                let subtitle = match (&notif.repo_full_name, &notif.work_item_ref) {
                    (Some(repo), Some(ref_str)) => Some(format!("{repo} {ref_str}")),
                    (Some(repo), None) => Some(repo.clone()),
                    (None, Some(ref_str)) => Some(ref_str.clone()),
                    (None, None) => None,
                };
                if let Err(err) =
                    send_desktop_notification(&notif.title, subtitle.as_deref(), &notif.body)
                {
                    warn!(error = %err, "failed to dispatch native desktop notification");
                }
            });
        orchestrator.start_background_loops().await;

        let (state, rebind_rx) =
            AppState::new(orchestrator, store, paths.clone(), server_cfg.clone());
        state.imports.recover().await;
        state.imports.start_status_sync();

        // Bind the initial HTTP socket BEFORE entering the tray run loop so port conflicts fail fast.
        let addr = server_cfg.socket_addr()?;
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("failed to bind FlowBench HTTP server on {addr}"))?;

        Ok::<_, anyhow::Error>((state, rebind_rx, listener))
    })?;

    let app = build_router(state.clone());
    let enable_tray = tray::should_enable_tray(args.no_tray);

    info!(
        home = %paths.home_dir.display(),
        url = %server_cfg.base_url(),
        requires_auth = server_cfg.requires_auth(),
        status_bar = enable_tray,
        "FlowBench daemon starting"
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    // Watch OS termination signals (SIGINT / SIGTERM) and propagate cleanly to both Axum and tray.
    {
        let shutdown_tx = shutdown_tx.clone();
        rt.spawn(async move {
            shutdown_signal().await;
            let _ = shutdown_tx.send(true);
            tray::stop_tray();
        });
    }

    let server_shutdown_rx = shutdown_rx.clone();
    let server_handle = rt.spawn(async move {
        let mut next_listener = Some(initial_listener);
        // Hot-rebind loop: cleanly swaps TcpListener whenever user updates port via Web/API!
        loop {
            let listener = match next_listener.take() {
                Some(l) => l,
                None => {
                    let addr = server_cfg.socket_addr()?;
                    TcpListener::bind(addr)
                        .await
                        .with_context(|| format!("failed to bind FlowBench HTTP server on {addr}"))?
                }
            };

            let listen_addr = listener
                .local_addr()
                .map(|a| a.to_string())
                .unwrap_or_else(|_| format!("{}:{}", server_cfg.host, server_cfg.port));
            info!(listen = %listen_addr, url = %server_cfg.base_url(), "FlowBench daemon listening");

            let mut shutdown_rebind = rebind_rx.clone();
            let mut shutdown_wait = server_shutdown_rx.clone();
            let serve_res = axum::serve(listener, app.clone())
                .with_graceful_shutdown(async move {
                    tokio::select! {
                        _ = wait_for_shutdown(&mut shutdown_wait) => {}
                        changed = shutdown_rebind.changed() => {
                            if changed.is_ok() {
                                info!("Server settings updated; hot-rebinding listener");
                            }
                        }
                    }
                })
                .await;

            if let Err(err) = serve_res {
                error!(error = %err, "HTTP server terminated with error");
                tray::stop_tray();
                return Err(err.into());
            }

            if *server_shutdown_rx.borrow() {
                break;
            }

            if rebind_rx.has_changed().unwrap_or(false) {
                server_cfg = rebind_rx.borrow_and_update().clone();
                continue;
            }
            break;
        }
        tray::stop_tray();
        Ok::<(), anyhow::Error>(())
    });

    let shutdown_orchestrator = state.orchestrator.clone();
    let shutdown_imports = state.imports.clone();
    let server_result = if enable_tray {
        tray::spawn_badge_sync_task(state.clone(), rt.handle(), shutdown_rx);
        tray::run_tray_on_main_thread(state, rt.handle().clone(), shutdown_tx.clone());
        let _ = shutdown_tx.send(true);
        rt.block_on(async {
            tokio::join!(
                shutdown_imports.shutdown(Duration::from_secs(4)),
                shutdown_orchestrator.graceful_shutdown(Duration::from_secs(4)),
            );
            match tokio::time::timeout(Duration::from_secs(3), server_handle).await {
                Ok(join_res) => join_res.context("HTTP server task panicked")?,
                Err(_) => {
                    warn!("Timed out waiting for HTTP server graceful shutdown");
                    Ok(())
                }
            }
        })
    } else {
        rt.block_on(async {
            let res = server_handle.await.context("HTTP server task panicked")?;
            tokio::join!(
                shutdown_imports.shutdown(Duration::from_secs(4)),
                shutdown_orchestrator.graceful_shutdown(Duration::from_secs(4)),
            );
            res
        })
    };

    rt.shutdown_timeout(Duration::from_secs(2));
    server_result?;
    info!("FlowBench daemon stopped cleanly");
    Ok(())
}

async fn wait_for_shutdown(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            break;
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}
