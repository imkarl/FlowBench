use std::fs;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 1024;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error(
        "invalid port {0}: port must be between 1024 and 65535 (ports below 1024 require elevated privileges)"
    )]
    PrivilegedOrZeroPort(u16),
    #[error("invalid host '{0}': must be a valid IP address or 'localhost'")]
    InvalidHost(String),
    #[error("port {host}:{port} is already in use or cannot be bound: {reason}")]
    PortUnavailable {
        host: String,
        port: u16,
        reason: String,
    },
    #[error("I/O error accessing config at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse config file {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("failed to serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[derive(Debug, Clone)]
pub struct FlowBenchPaths {
    pub home_dir: PathBuf,
    pub config_file: PathBuf,
    pub db_file: PathBuf,
    pub artifacts_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    pub logs_dir: PathBuf,
}

impl FlowBenchPaths {
    pub fn resolve(override_home: Option<&Path>) -> Self {
        let home_dir = if let Some(h) = override_home {
            h.to_path_buf()
        } else if let Ok(env_home) = std::env::var("FLOWBENCH_HOME")
            && !env_home.trim().is_empty()
        {
            PathBuf::from(env_home)
        } else {
            default_data_dir()
        };

        let logs_dir = if override_home.is_some() || std::env::var("FLOWBENCH_HOME").is_ok() {
            home_dir.join("logs")
        } else {
            default_logs_dir(&home_dir)
        };

        Self {
            config_file: home_dir.join("config.toml"),
            db_file: home_dir.join("flowbench.sqlite"),
            artifacts_dir: home_dir.join("artifacts"),
            worktrees_dir: home_dir.join("worktrees"),
            logs_dir,
            home_dir,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.home_dir)?;
        fs::create_dir_all(&self.artifacts_dir)?;
        fs::create_dir_all(&self.worktrees_dir)?;
        fs::create_dir_all(&self.logs_dir)?;
        fs::create_dir_all(self.uploads_dir())?;
        Ok(())
    }

    /// Holds user-uploaded images pasted or dropped into problem descriptions.
    pub fn uploads_dir(&self) -> PathBuf {
        self.home_dir.join("uploads")
    }

    /// Holds the logs and temporary outputs of every stage run of one work item.
    pub fn work_item_artifacts_dir(&self, work_item_id: &str) -> PathBuf {
        self.artifacts_dir.join(work_item_id.replace('#', "_"))
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            return home
                .join("Library")
                .join("Application Support")
                .join("FlowBench");
        }
    }
    if let Some(data) = dirs::data_local_dir() {
        return data.join("flowbench");
    }
    PathBuf::from(".flowbench-data")
}

fn default_logs_dir(home_dir: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            return home.join("Library").join("Logs").join("FlowBench");
        }
    }
    home_dir.join("logs")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ServerConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// Required automatically when host is non-loopback (e.g., 0.0.0.0).
    #[serde(default)]
    pub auth_token: Option<String>,
}

fn default_host() -> String {
    DEFAULT_HOST.to_string()
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            auth_token: None,
        }
    }
}

impl ServerConfig {
    pub fn is_loopback(&self) -> bool {
        if self.host.eq_ignore_ascii_case("localhost") {
            return true;
        }
        self.host
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
    }

    pub fn requires_auth(&self) -> bool {
        !self.is_loopback()
    }

    pub fn ensure_auth_token_if_needed(&mut self) -> bool {
        if self.requires_auth()
            && self
                .auth_token
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            self.auth_token = Some(format!("fb_{}", Uuid::new_v4().simple()));
            true
        } else {
            false
        }
    }

    pub fn base_url(&self) -> String {
        let host = if self.host == "0.0.0.0" {
            "127.0.0.1"
        } else {
            self.host.as_str()
        };
        format!("http://{host}:{}", self.port)
    }

    pub fn socket_addr(&self) -> Result<SocketAddr, ConfigError> {
        let ip: IpAddr = if self.host.eq_ignore_ascii_case("localhost") {
            IpAddr::from([127, 0, 0, 1])
        } else {
            self.host
                .parse()
                .map_err(|_| ConfigError::InvalidHost(self.host.clone()))?
        };
        Ok(SocketAddr::new(ip, self.port))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BootstrapConfig {
    #[serde(default)]
    pub server: ServerConfig,
}

#[derive(Debug, Clone, Default)]
pub struct ServerOverrides {
    pub cli_host: Option<String>,
    pub cli_port: Option<u16>,
    pub env_host: Option<String>,
    pub env_port: Option<u16>,
}

impl ServerOverrides {
    pub fn from_cli_and_env(cli_host: Option<String>, cli_port: Option<u16>) -> Self {
        let env_host = std::env::var("FLOWBENCH_HOST")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let env_port = std::env::var("FLOWBENCH_PORT")
            .ok()
            .and_then(|v| v.trim().parse::<u16>().ok());
        Self {
            cli_host,
            cli_port,
            env_host,
            env_port,
        }
    }
}

/// Priority: CLI args > FLOWBENCH_HOST/FLOWBENCH_PORT > config.toml > default (127.0.0.1:1024)
pub fn resolve_server_config(
    file_config: &BootstrapConfig,
    overrides: &ServerOverrides,
) -> Result<ServerConfig, ConfigError> {
    let host = overrides
        .cli_host
        .clone()
        .or_else(|| overrides.env_host.clone())
        .unwrap_or_else(|| file_config.server.host.clone());

    let port = overrides
        .cli_port
        .or(overrides.env_port)
        .unwrap_or(file_config.server.port);

    validate_host(&host)?;
    validate_port(port, false)?;

    let mut resolved = ServerConfig {
        host,
        port,
        auth_token: file_config.server.auth_token.clone(),
    };
    resolved.ensure_auth_token_if_needed();
    Ok(resolved)
}

pub fn validate_host(host: &str) -> Result<(), ConfigError> {
    if host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok() {
        Ok(())
    } else {
        Err(ConfigError::InvalidHost(host.to_string()))
    }
}

pub fn validate_port(port: u16, allow_privileged: bool) -> Result<(), ConfigError> {
    if port == 0 || (!allow_privileged && port < 1024) {
        return Err(ConfigError::PrivilegedOrZeroPort(port));
    }
    Ok(())
}

pub fn check_port_available(host: &str, port: u16) -> Result<(), ConfigError> {
    validate_host(host)?;
    validate_port(port, false)?;
    let cfg = ServerConfig {
        host: host.to_string(),
        port,
        auth_token: None,
    };
    let addr = cfg.socket_addr()?;
    TcpListener::bind(addr).map_err(|e| ConfigError::PortUnavailable {
        host: host.to_string(),
        port,
        reason: e.to_string(),
    })?;
    Ok(())
}

pub fn load_bootstrap_config(path: &Path) -> Result<BootstrapConfig, ConfigError> {
    if !path.exists() {
        return Ok(BootstrapConfig::default());
    }
    let content = fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    toml::from_str(&content).map_err(|source| ConfigError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

pub fn save_bootstrap_config(path: &Path, config: &BootstrapConfig) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|source| ConfigError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let serialized = toml::to_string_pretty(config)?;
    fs::write(path, serialized).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })
}
