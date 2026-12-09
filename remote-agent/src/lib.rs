//! Standalone runtime and configuration primitives for Neo Forge Remote Agent.
//! This crate deliberately has no dependency on Tauri.

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tracing::{info, warn};
use url::Url;

const STARTING: u8 = 0;
const RUNNING: u8 = 1;
const STOPPING: u8 = 2;
const STOPPED: u8 = 3;
const FAILED: u8 = 4;

#[derive(Debug, Error)]
pub enum AgentError {
    #[error("I/O operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("Configuration JSON is invalid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("Unable to determine a platform configuration directory")]
    ConfigDirectoryUnavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AgentConfig {
    pub forge_base_url: String,
    pub data_dir: PathBuf,
    pub log_level: String,
    pub shutdown_grace_period_secs: u64,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            forge_base_url: "http://127.0.0.1:7860".to_owned(),
            data_dir: default_data_dir(),
            log_level: "info".to_owned(),
            shutdown_grace_period_secs: 20,
        }
    }
}

impl AgentConfig {
    /// Load JSON configuration, creating a default file on first launch.
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, AgentError> {
        let path = path.as_ref();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let config = if path.exists() {
            let content = fs::read_to_string(path)?;
            serde_json::from_str::<Self>(&content)?
        } else {
            let config = Self::default();
            fs::write(path, serde_json::to_vec_pretty(&config)?)?;
            config
        };
        config.validate()?;
        fs::create_dir_all(&config.data_dir)?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), AgentError> {
        let parsed = Url::parse(&self.forge_base_url).map_err(|error| {
            AgentError::InvalidConfig(format!("forge_base_url is not a valid URL: {error}"))
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(AgentError::InvalidConfig(
                "forge_base_url must be an absolute http:// or https:// URL".to_owned(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(AgentError::InvalidConfig(
                "forge_base_url must not contain embedded credentials".to_owned(),
            ));
        }
        if !matches!(
            self.log_level.to_ascii_lowercase().as_str(),
            "trace" | "debug" | "info" | "warn" | "error"
        ) {
            return Err(AgentError::InvalidConfig(
                "log_level must be trace, debug, info, warn, or error".to_owned(),
            ));
        }
        if !(1..=300).contains(&self.shutdown_grace_period_secs) {
            return Err(AgentError::InvalidConfig(
                "shutdown_grace_period_secs must be between 1 and 300".to_owned(),
            ));
        }
        Ok(())
    }
}

pub fn default_config_path() -> Result<PathBuf, AgentError> {
    let dirs = ProjectDirs::from("com", "NeoForge", "RemoteAgent")
        .ok_or(AgentError::ConfigDirectoryUnavailable)?;
    Ok(dirs.config_dir().join("agent.json"))
}

fn default_data_dir() -> PathBuf {
    ProjectDirs::from("com", "NeoForge", "RemoteAgent")
        .map(|dirs| dirs.data_dir().to_path_buf())
        .unwrap_or_else(std::env::temp_dir)
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
}

impl AgentStatus {
    fn from_code(code: u8) -> Self {
        match code {
            RUNNING => Self::Running,
            STOPPING => Self::Stopping,
            STOPPED => Self::Stopped,
            FAILED => Self::Failed,
            _ => Self::Starting,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthSnapshot {
    pub status: AgentStatus,
    pub started_at_unix_secs: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct AgentRuntime {
    status: Arc<AtomicU8>,
    started_at_unix_secs: Arc<AtomicU64>,
}

impl Default for AgentRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentRuntime {
    pub fn new() -> Self {
        Self {
            status: Arc::new(AtomicU8::new(STARTING)),
            started_at_unix_secs: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn start(&self) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        self.started_at_unix_secs.store(now, Ordering::Release);
        self.status.store(RUNNING, Ordering::Release);
        info!("Remote Agent runtime started");
    }

    /// Idempotent shutdown request, safe to call from a signal handler.
    pub fn request_shutdown(&self) {
        let current = self.status.load(Ordering::Acquire);
        if current == RUNNING || current == STARTING {
            self.status.store(STOPPING, Ordering::Release);
            info!("Remote Agent shutdown requested");
        }
        self.status.store(STOPPED, Ordering::Release);
    }

    pub fn mark_failed(&self, reason: &str) {
        warn!(reason, "Remote Agent runtime failed");
        self.status.store(FAILED, Ordering::Release);
    }

    pub fn health(&self) -> HealthSnapshot {
        let started = self.started_at_unix_secs.load(Ordering::Acquire);
        HealthSnapshot {
            status: AgentStatus::from_code(self.status.load(Ordering::Acquire)),
            started_at_unix_secs: (started != 0).then_some(started),
        }
    }

    pub fn wait_until_stopped(&self) {
        loop {
            match self.health().status {
                AgentStatus::Stopping | AgentStatus::Stopped | AgentStatus::Failed => break,
                AgentStatus::Starting | AgentStatus::Running => {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn default_config_passes_validation() {
        assert!(AgentConfig::default().validate().is_ok());
    }

    #[test]
    fn rejects_non_http_forge_url() {
        let config = AgentConfig {
            forge_base_url: "ftp://localhost:7860".into(),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_embedded_credentials() {
        let config = AgentConfig {
            forge_base_url: "http://user:secret@localhost:7860".into(),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn creates_default_config_file() {
        let dir = tempdir().expect("temporary directory");
        let path = dir.path().join("nested").join("agent.json");
        let config = AgentConfig::load_or_create(&path).expect("default config");
        assert_eq!(config.forge_base_url, "http://127.0.0.1:7860");
        assert!(path.is_file());
    }

    #[test]
    fn runtime_lifecycle_is_queryable() {
        let runtime = AgentRuntime::new();
        assert_eq!(runtime.health().status, AgentStatus::Starting);
        runtime.start();
        assert_eq!(runtime.health().status, AgentStatus::Running);
        assert!(runtime.health().started_at_unix_secs.is_some());
        runtime.request_shutdown();
        assert_eq!(runtime.health().status, AgentStatus::Stopped);
    }

    #[test]
    fn runtime_can_report_failure() {
        let runtime = AgentRuntime::new();
        runtime.mark_failed("test failure");
        assert_eq!(runtime.health().status, AgentStatus::Failed);
    }
}
