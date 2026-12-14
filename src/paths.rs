use anyhow::{Context, Result};
use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Resolved XDG-compliant paths for tend configuration, persistent state, and runtime IPC.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub config_file: PathBuf,
    pub state_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub socket_path: PathBuf,
    pub lock_path: PathBuf,
    pub snapshot_path: PathBuf,
    pub daemon_log_path: PathBuf,
    pub events_log_path: PathBuf,
    pub initialized_marker: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Result<Self> {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME environment variable is not set")?;

        let config_dir = if let Some(p) = env::var_os("TEND_CONFIG_DIR") {
            PathBuf::from(p)
        } else if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(xdg).join("tend")
        } else {
            home.join(".config").join("tend")
        };

        let state_dir = if let Some(p) = env::var_os("TEND_STATE_DIR") {
            PathBuf::from(p)
        } else if let Some(xdg) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
            PathBuf::from(xdg).join("tend")
        } else {
            home.join(".local").join("state").join("tend")
        };

        let runtime_dir = if let Some(p) = env::var_os("TEND_RUNTIME_DIR") {
            PathBuf::from(p)
        } else if let Some(xdg) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
            let candidate = PathBuf::from(xdg).join("tend");
            if is_parent_writable(&candidate) {
                candidate
            } else {
                state_dir.clone()
            }
        } else {
            state_dir.clone()
        };

        Ok(Self {
            config_file: config_dir.join("config.toml"),
            socket_path: runtime_dir.join("tend.sock"),
            lock_path: runtime_dir.join("tend.lock"),
            snapshot_path: state_dir.join("snapshot.json"),
            daemon_log_path: state_dir.join("daemon.log"),
            events_log_path: state_dir.join("events.jsonl"),
            initialized_marker: state_dir.join("initialized"),
            config_dir,
            state_dir,
            runtime_dir,
        })
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        create_private_dir(&self.config_dir)?;
        create_private_dir(&self.state_dir)?;
        create_private_dir(&self.runtime_dir)?;
        Ok(())
    }
}

fn is_parent_writable(dir: &Path) -> bool {
    if dir.exists() {
        return fs::metadata(dir).map(|m| m.is_dir()).unwrap_or(false)
            && fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(".probe"))
                .map(|_| {
                    let _ = fs::remove_file(dir.join(".probe"));
                    true
                })
                .unwrap_or(false);
    }
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(dir).is_ok() && fs::metadata(parent).is_ok()
    } else {
        false
    }
}

fn create_private_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)
        .with_context(|| format!("failed to create directory {}", path.display()))?;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    Ok(())
}
