use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Local filesystem layout replacing VPS `/app/*`, `/tmp/*`, and remote SFTP paths.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPaths {
    pub root: PathBuf,
    pub queue_file: PathBuf,
    pub sessions_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub submissions_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub selector_failures_log: PathBuf,
    pub health_log: PathBuf,
}

impl LocalPaths {
    pub fn from_root(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        let data = root.join("data");
        let logs_dir = data.join("logs");
        Self {
            queue_file: data.join("queue.json"),
            sessions_dir: data.join("sessions"),
            backups_dir: data.join("backups"),
            submissions_dir: data.join("submissions"),
            selector_failures_log: logs_dir.join("selector_failures.md"),
            health_log: logs_dir.join("weekly_checks.log"),
            logs_dir,
            root,
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        for dir in [
            &self.sessions_dir,
            &self.backups_dir,
            &self.submissions_dir,
            &self.logs_dir,
        ] {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("failed to create directory {}", dir.display()))?;
        }
        Ok(())
    }
}
