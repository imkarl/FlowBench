use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use clap::{Parser, Subcommand};
use flowbench_agent::{detect_system_proxy, probe_agent_catalog};
use flowbench_core::{
    BootstrapConfig, FlowBenchPaths, ServerConfig, ServerOverrides, check_port_available,
    load_bootstrap_config, resolve_server_config, save_bootstrap_config, validate_host,
    validate_port,
};
use flowbench_github::probe_gh_status;
use flowbench_service::{
    ServiceSpec, install_service, open_browser_url, restart_service, service_status, start_service,
    stop_service, uninstall_service,
};
use reqwest::Client;
use serde_json::{Value, json};

#[derive(Debug, Parser)]
#[command(
    name = "flowbench",
    version,
    about = "FlowBench (流工台) CLI — manage background daemon, ports, doctor checks, and issues"
)]
struct Cli {
    /// Custom FlowBench home directory (overrides FLOWBENCH_HOME)
    #[arg(long, global = true)]
    home: Option<PathBuf>,
    /// Override daemon host
    #[arg(long, global = true)]
    host: Option<String>,
    /// Override daemon port
    #[arg(long, global = true)]
    port: Option<u16>,
    /// Output machine-readable JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Manage background daemon service and autostart
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Open FlowBench Web console in your browser
    Open,
    /// Inspect port availability, gh auth, real Agent CLI paths (skipping shims), and autostart status
    Doctor,
    /// Show live daemon status and work item summary
    Status,
    /// Submit a problem description (instead of a GitHub issue) into the automation pipeline
    Add {
        /// Repository ID or owner/name
        repo: String,
        /// Problem description text (reads from stdin if omitted or '-')
        description: Option<String>,
        /// Optional concise title (auto-derived from description if omitted)
        #[arg(short, long)]
        title: Option<String>,
        /// Read problem description from a file (e.g., Markdown spec)
        #[arg(short = 'f', long)]
        file: Option<PathBuf>,
        /// Optional labels (repeatable or comma-separated)
        #[arg(short, long = "label", value_delimiter = ',')]
        labels: Vec<String>,
    },
    /// Manually trigger automation for a GitHub issue
    Trigger {
        /// Repository ID or owner/name
        repo: String,
        /// GitHub issue number
        issue_num: i64,
    },
    /// Pause a single work item or all non-blocker items (retains all records)
    Pause {
        /// Work item ID (e.g., <repo_id>#42)
        work_item_id: Option<String>,
        /// Pause all pausable items and freeze global scheduler (skips paused_for_decision)
        #[arg(long)]
        all: bool,
    },
    /// Resume a manually paused or waiting_external work item (or --all paused_by_user items)
    Resume {
        /// Work item ID
        work_item_id: Option<String>,
        /// Resume all paused_by_user items and unfreeze global scheduler
        #[arg(long)]
        all: bool,
    },
    /// Suspend a paused_for_decision work item while awaiting external GitHub reply (auto-wakes on update)
    WaitExternal {
        /// Work item ID (e.g., <repo_id>#42)
        work_item_id: String,
        /// Optional description of what external reply/artifact is awaited
        #[arg(short, long)]
        note: Option<String>,
        /// Optional GitHub follow-up comment text to post before suspending
        #[arg(short, long)]
        comment: Option<String>,
    },
    /// Cancel a single work item or all active items (never deletes records/logs/resume commands)
    Cancel {
        /// Work item ID
        work_item_id: Option<String>,
        /// Cancel all active items
        #[arg(long)]
        all: bool,
    },
    /// Archive one or more completed/delivered work items (moves them out of the console list)
    Archive {
        /// One or more work item IDs (e.g., <repo_id>#42 <repo_id>#problem-1)
        #[arg(required = true)]
        work_item_ids: Vec<String>,
    },
    /// Unarchive one or more archived work items (returns them to the console list)
    Unarchive {
        /// One or more work item IDs
        #[arg(required = true)]
        work_item_ids: Vec<String>,
    },
    /// Permanently delete one or more work items (including logs, blockers, and local worktrees)
    Delete {
        /// One or more work item IDs (e.g., <repo_id>#42 <repo_id>#problem-1)
        #[arg(required = true)]
        work_item_ids: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ServiceAction {
    /// Register autostart service and start flowbenchd
    Install,
    /// Stop and remove autostart service
    Uninstall,
    /// Start background service
    Start,
    /// Stop background service
    Stop,
    /// Restart background service
    Restart,
    /// Print background service status
    Status,
    /// Update listening port (1024..=65535) and smoothly apply
    SetPort {
        /// New listening port (default 1024)
        port: u16,
        /// Optional new listening host (default keeps current)
        #[arg(long)]
        host: Option<String>,
    },
}

fn build_local_http_client() -> Client {
    // Always bypass system HTTP_PROXY for local daemon requests (prevents Clash/Surge hijacking 127.0.0.1)
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("build local reqwest client")
}

fn encode_work_item_id(id: &str) -> String {
    id.replace('%', "%25")
        .replace('#', "%23")
        .replace('/', "%2F")
}

fn attach_auth(req: reqwest::RequestBuilder, server: &ServerConfig) -> reqwest::RequestBuilder {
    if server.requires_auth()
        && let Some(tok) = &server.auth_token
    {
        req.bearer_auth(tok)
    } else {
        req
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = FlowBenchPaths::resolve(cli.home.as_deref());
    let bootstrap = load_bootstrap_config(&paths.config_file).unwrap_or_default();
    let overrides = ServerOverrides::from_cli_and_env(cli.host.clone(), cli.port);
    let server_cfg = resolve_server_config(&bootstrap, &overrides)?;
    let http = build_local_http_client();

    match cli.command {
        Commands::Service { action } => {
            let spec = ServiceSpec::discover(cli.home.as_deref(), None);
            match action {
                ServiceAction::Install => {
                    let st = install_service(&spec)?;
                    print_or_json(cli.json, &st, || {
                        println!(
                            "FlowBench service installed ({}) -> {}",
                            st.label, st.service_file
                        );
                        println!("Console URL: {}", server_cfg.base_url());
                    });
                }
                ServiceAction::Uninstall => {
                    let st = uninstall_service(&spec)?;
                    print_or_json(cli.json, &st, || {
                        println!("FlowBench service uninstalled ({})", st.label);
                    });
                }
                ServiceAction::Start => {
                    let st = start_service(&spec)?;
                    print_or_json(cli.json, &st, || {
                        println!("FlowBench service started (running={})", st.running);
                    });
                }
                ServiceAction::Stop => {
                    let st = stop_service(&spec)?;
                    print_or_json(cli.json, &st, || {
                        println!("FlowBench service stopped (running={})", st.running);
                    });
                }
                ServiceAction::Restart => {
                    let st = restart_service(&spec)?;
                    print_or_json(cli.json, &st, || {
                        println!("FlowBench service restarted (running={})", st.running);
                    });
                }
                ServiceAction::Status => {
                    let st = service_status(&spec)?;
                    let health_ok = http
                        .get(format!("{}/api/v1/health", server_cfg.base_url()))
                        .send()
                        .await
                        .map(|r| r.status().is_success())
                        .unwrap_or(false);
                    let val = json!({
                        "service": st,
                        "daemon_reachable": health_ok,
                        "base_url": server_cfg.base_url(),
                    });
                    print_or_json(cli.json, &val, || {
                        println!("Service: {} ({})", st.label, st.platform);
                        println!("Installed: {} | Running: {}", st.installed, st.running);
                        println!(
                            "Daemon HTTP reachable: {} ({})",
                            health_ok,
                            server_cfg.base_url()
                        );
                        println!("Service file: {}", st.service_file);
                        println!("Log file: {}", st.log_file);
                    });
                }
                ServiceAction::SetPort { port, host } => {
                    let new_host = host.unwrap_or_else(|| server_cfg.host.clone());
                    validate_host(&new_host)?;
                    validate_port(port, false)?;

                    // If daemon is currently running, update through its API for graceful hot-rebind
                    let api_url = format!("{}/api/v1/settings/server", server_cfg.base_url());
                    let resp = attach_auth(http.put(&api_url), &server_cfg)
                        .json(&json!({
                            "host": new_host,
                            "port": port,
                            "apply_immediately": true
                        }))
                        .send()
                        .await;

                    match resp {
                        Ok(r) if r.status().is_success() => {
                            let body: Value = r.json().await.unwrap_or(json!({}));
                            print_or_json(cli.json, &body, || {
                                println!(
                                    "Updated FlowBench listening address to http://{new_host}:{port} (live rebind applied)"
                                );
                            });
                        }
                        Ok(r) => {
                            let status = r.status();
                            let text = r.text().await.unwrap_or_default();
                            return Err(anyhow!("Daemon rejected port update ({status}): {text}"));
                        }
                        Err(_) => {
                            // Daemon not running: pre-check port availability and write config.toml directly
                            if new_host != server_cfg.host || port != server_cfg.port {
                                check_port_available(&new_host, port)?;
                            }
                            let mut next = ServerConfig {
                                host: new_host.clone(),
                                port,
                                auth_token: server_cfg.auth_token.clone(),
                            };
                            next.ensure_auth_token_if_needed();
                            save_bootstrap_config(
                                &paths.config_file,
                                &BootstrapConfig {
                                    server: next.clone(),
                                },
                            )?;
                            let out = json!({
                                "saved": true,
                                "host": next.host,
                                "port": next.port,
                                "base_url": next.base_url(),
                                "config_file": paths.config_file,
                            });
                            print_or_json(cli.json, &out, || {
                                println!(
                                    "Saved new listening address {} to {}",
                                    next.base_url(),
                                    paths.config_file.display()
                                );
                            });
                        }
                    }
                }
            }
        }
        Commands::Open => {
            let url = server_cfg.base_url();
            open_browser_url(&url)?;
            println!("Opened {url}");
        }
        Commands::Doctor => {
            let daemon_health: Option<Value> = match http
                .get(format!("{}/api/v1/health", server_cfg.base_url()))
                .send()
                .await
            {
                Ok(r) if r.status().is_success() => r.json::<Value>().await.ok(),
                _ => None,
            };

            let port_check = if daemon_health.is_some() {
                "in_use_by_flowbenchd".to_string()
            } else {
                match check_port_available(&server_cfg.host, server_cfg.port) {
                    Ok(()) => "available".to_string(),
                    Err(e) => format!("conflict: {e}"),
                }
            };

            let empty_overrides = HashMap::new();
            let (gh, agents) = tokio::join!(
                probe_gh_status(),
                probe_agent_catalog(&empty_overrides, true)
            );
            let system_proxy = detect_system_proxy().redacted();
            let spec = ServiceSpec::discover(cli.home.as_deref(), None);
            let svc = service_status(&spec).ok();

            let report = json!({
                "home_dir": paths.home_dir,
                "config_file": paths.config_file,
                "server": {
                    "host": server_cfg.host,
                    "port": server_cfg.port,
                    "base_url": server_cfg.base_url(),
                    "port_status": port_check,
                    "daemon_running": daemon_health.is_some(),
                },
                "github": gh,
                "agents": agents,
                "system_proxy": system_proxy,
                "service": svc,
            });

            print_or_json(cli.json, &report, || {
                println!("=== FlowBench Doctor ===");
                println!("Home:   {}", paths.home_dir.display());
                println!(
                    "Server: {} (port: {}, daemon_running: {})",
                    server_cfg.base_url(),
                    port_check,
                    daemon_health.is_some()
                );
                println!(
                    "GitHub: gh={} path={} auth={} login={}",
                    gh.installed,
                    gh.resolved_path.as_deref().unwrap_or("-"),
                    gh.authenticated,
                    gh.login.as_deref().unwrap_or("-")
                );
                println!("Agents:");
                for a in &agents {
                    let shim_note = if a.skipped_shims.is_empty() {
                        String::new()
                    } else {
                        format!(" [skipped shims: {}]", a.skipped_shims.join(", "))
                    };
                    println!(
                        "  - {:<10} available={:<5} path={}{}",
                        a.id,
                        a.available,
                        a.resolved_path.as_deref().unwrap_or("-"),
                        shim_note
                    );
                }
                println!(
                    "Proxy:  source={} http={} https={} socks={}",
                    system_proxy.source,
                    system_proxy.http_proxy.as_deref().unwrap_or("-"),
                    system_proxy.https_proxy.as_deref().unwrap_or("-"),
                    system_proxy.all_proxy.as_deref().unwrap_or("-")
                );
                if let Some(s) = &svc {
                    println!(
                        "Service: {} installed={} running={}",
                        s.label, s.installed, s.running
                    );
                }
            });
        }
        Commands::Status => {
            let health: Value = attach_auth(
                http.get(format!("{}/api/v1/health", server_cfg.base_url())),
                &server_cfg,
            )
            .send()
            .await
            .with_context(|| {
                format!(
                    "cannot reach flowbenchd at {}; is it running?",
                    server_cfg.base_url()
                )
            })?
            .error_for_status()?
            .json()
            .await?;

            let items: Value = attach_auth(
                http.get(format!("{}/api/v1/work-items", server_cfg.base_url())),
                &server_cfg,
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

            let out = json!({ "health": health, "work_items": items["work_items"] });
            print_or_json(cli.json, &out, || {
                let archived_count = health["counts"]["archived"].as_u64().unwrap_or(0);
                println!(
                    "FlowBench {} ({}) | scheduler_paused={} | archived={}",
                    health["version"].as_str().unwrap_or("?"),
                    health["base_url"].as_str().unwrap_or("?"),
                    health["scheduler_paused"].as_bool().unwrap_or(false),
                    archived_count
                );
                if let Some(arr) = items["work_items"].as_array() {
                    println!("Work Items ({}):", arr.len());
                    for wi in arr {
                        let num = wi["external_number"].as_i64().unwrap_or(0);
                        let display_ref = if wi["source_kind"].as_str() == Some("problem") {
                            format!("P-{num}")
                        } else {
                            format!("#{num}")
                        };
                        println!(
                            "  - {} [{} {:>3}%] {} {}",
                            wi["id"].as_str().unwrap_or(""),
                            wi["status"].as_str().unwrap_or(""),
                            wi["overall_progress"].as_i64().unwrap_or(0),
                            display_ref,
                            wi["title"].as_str().unwrap_or("")
                        );
                    }
                }
            });
        }
        Commands::Add {
            repo,
            description,
            title,
            file,
            labels,
        } => {
            let desc = if let Some(path) = file {
                std::fs::read_to_string(&path).with_context(|| {
                    format!("failed to read problem description file {}", path.display())
                })?
            } else if let Some(text) = description.filter(|s| s != "-") {
                text
            } else {
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .context("failed to read problem description from stdin")?;
                buf
            };
            if desc.trim().is_empty() {
                return Err(anyhow!(
                    "problem description cannot be empty (pass text, --file <path>, or pipe via stdin)"
                ));
            }
            let resp = attach_auth(
                http.post(format!("{}/api/v1/work-items", server_cfg.base_url())),
                &server_cfg,
            )
            .json(&json!({
                "repo": repo,
                "title": title,
                "description": desc,
                "labels": labels,
            }))
            .send()
            .await?;
            handle_api_response(resp, cli.json, "Added problem work item").await?;
        }
        Commands::Trigger { repo, issue_num } => {
            let resp = attach_auth(
                http.post(format!(
                    "{}/api/v1/work-items/trigger",
                    server_cfg.base_url()
                )),
                &server_cfg,
            )
            .json(&json!({ "repo": repo, "issue_number": issue_num }))
            .send()
            .await?;
            handle_api_response(resp, cli.json, "Triggered work item").await?;
        }
        Commands::Pause { work_item_id, all } => {
            let url = if all {
                format!("{}/api/v1/work-items/pause-all", server_cfg.base_url())
            } else {
                let id = work_item_id.ok_or_else(|| anyhow!("specify <work_item_id> or --all"))?;
                format!(
                    "{}/api/v1/work-items/{}/pause",
                    server_cfg.base_url(),
                    encode_work_item_id(&id)
                )
            };
            let resp = attach_auth(http.post(url), &server_cfg).send().await?;
            handle_api_response(resp, cli.json, "Paused").await?;
        }
        Commands::Resume { work_item_id, all } => {
            let url = if all {
                format!("{}/api/v1/work-items/resume-all", server_cfg.base_url())
            } else {
                let id = work_item_id.ok_or_else(|| anyhow!("specify <work_item_id> or --all"))?;
                format!(
                    "{}/api/v1/work-items/{}/resume",
                    server_cfg.base_url(),
                    encode_work_item_id(&id)
                )
            };
            let resp = attach_auth(http.post(url), &server_cfg).send().await?;
            handle_api_response(resp, cli.json, "Resumed").await?;
        }
        Commands::WaitExternal {
            work_item_id,
            note,
            comment,
        } => {
            let post_comment = comment
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty());
            let url = format!(
                "{}/api/v1/work-items/{}/wait-external",
                server_cfg.base_url(),
                encode_work_item_id(&work_item_id)
            );
            let resp = attach_auth(http.post(url), &server_cfg)
                .json(&json!({
                    "note": note,
                    "comment_body": comment,
                    "post_comment": post_comment,
                }))
                .send()
                .await?;
            handle_api_response(resp, cli.json, "Waiting external").await?;
        }
        Commands::Cancel { work_item_id, all } => {
            let url = if all {
                format!("{}/api/v1/work-items/cancel-all", server_cfg.base_url())
            } else {
                let id = work_item_id.ok_or_else(|| anyhow!("specify <work_item_id> or --all"))?;
                format!(
                    "{}/api/v1/work-items/{}/cancel",
                    server_cfg.base_url(),
                    encode_work_item_id(&id)
                )
            };
            let resp = attach_auth(http.post(url), &server_cfg).send().await?;
            handle_api_response(resp, cli.json, "Cancelled").await?;
        }
        Commands::Archive { work_item_ids } => {
            if work_item_ids.len() == 1 {
                let url = format!(
                    "{}/api/v1/work-items/{}/archive",
                    server_cfg.base_url(),
                    encode_work_item_id(&work_item_ids[0])
                );
                let resp = attach_auth(http.post(url), &server_cfg).send().await?;
                handle_api_response(resp, cli.json, "Archived work item").await?;
            } else {
                let url = format!(
                    "{}/api/v1/work-items/batch-archive",
                    server_cfg.base_url()
                );
                let resp = attach_auth(http.post(url), &server_cfg)
                    .json(&json!({ "ids": work_item_ids }))
                    .send()
                    .await?;
                handle_api_response(resp, cli.json, "Batch archived work items").await?;
            }
        }
        Commands::Unarchive { work_item_ids } => {
            if work_item_ids.len() == 1 {
                let url = format!(
                    "{}/api/v1/work-items/{}/unarchive",
                    server_cfg.base_url(),
                    encode_work_item_id(&work_item_ids[0])
                );
                let resp = attach_auth(http.post(url), &server_cfg).send().await?;
                handle_api_response(resp, cli.json, "Unarchived work item").await?;
            } else {
                let url = format!(
                    "{}/api/v1/work-items/batch-unarchive",
                    server_cfg.base_url()
                );
                let resp = attach_auth(http.post(url), &server_cfg)
                    .json(&json!({ "ids": work_item_ids }))
                    .send()
                    .await?;
                handle_api_response(resp, cli.json, "Batch unarchived work items").await?;
            }
        }
        Commands::Delete { work_item_ids } => {
            if work_item_ids.len() == 1 {
                let url = format!(
                    "{}/api/v1/work-items/{}",
                    server_cfg.base_url(),
                    encode_work_item_id(&work_item_ids[0])
                );
                let resp = attach_auth(http.delete(url), &server_cfg).send().await?;
                handle_api_response(resp, cli.json, "Deleted work item").await?;
            } else {
                let url = format!(
                    "{}/api/v1/work-items/batch-delete",
                    server_cfg.base_url()
                );
                let resp = attach_auth(http.post(url), &server_cfg)
                    .json(&json!({ "ids": work_item_ids }))
                    .send()
                    .await?;
                handle_api_response(resp, cli.json, "Batch deleted work items").await?;
            }
        }
    }

    Ok(())
}

async fn handle_api_response(resp: reqwest::Response, as_json: bool, label: &str) -> Result<()> {
    let status = resp.status();
    let body: Value = resp
        .json()
        .await
        .unwrap_or_else(|_| json!({ "status": status.as_u16() }));
    if !status.is_success() {
        let msg = body["error"].as_str().unwrap_or("request failed");
        return Err(anyhow!("HTTP {}: {}", status.as_u16(), msg));
    }
    print_or_json(as_json, &body, || {
        println!(
            "{label}: {}",
            serde_json::to_string_pretty(&body).unwrap_or_default()
        );
    });
    Ok(())
}

fn print_or_json<T: serde::Serialize, F: FnOnce()>(as_json: bool, val: &T, human: F) {
    if as_json {
        println!(
            "{}",
            serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        human();
    }
}
