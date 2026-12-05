use crate::config::LocalPaths;
use anyhow::Result;
use chrono::Utc;
use serde::Serialize;
use std::process::Command;
use std::time::{Duration, SystemTime};

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub queue_pending: usize,
    pub stale_sessions: usize,
    pub selector_failures: usize,
    pub has_ffmpeg: bool,
    pub has_moli: bool,
    pub has_lightpanda: bool,
}

fn binary_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Local equivalent of `whop_weekly_check.sh` (no SSH/VPS required).
pub fn run_health_check(paths: &LocalPaths) -> Result<HealthReport> {
    paths.ensure_dirs()?;

    let queue_pending = if paths.queue_file.exists() {
        let raw = std::fs::read_to_string(&paths.queue_file)?;
        serde_json::from_str::<Vec<serde_json::Value>>(&raw)
            .map(|v| v.len())
            .unwrap_or(0)
    } else {
        0
    };

    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(27 * 86_400))
        .unwrap_or(SystemTime::UNIX_EPOCH);

    let mut stale_sessions = 0usize;
    if paths.sessions_dir.exists() {
        for entry in std::fs::read_dir(&paths.sessions_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("crx") {
                if let Ok(meta) = entry.metadata() {
                    if let Ok(modified) = meta.modified() {
                        if modified < cutoff {
                            stale_sessions += 1;
                        }
                    }
                }
            }
        }
    }

    let selector_failures = if paths.selector_failures_log.exists() {
        std::fs::read_to_string(&paths.selector_failures_log)?
            .lines()
            .count()
    } else {
        0
    };

    let report = HealthReport {
        queue_pending,
        stale_sessions,
        selector_failures,
        has_ffmpeg: binary_exists("ffmpeg"),
        has_moli: binary_exists("moli"),
        has_lightpanda: binary_exists("lightpanda"),
    };

    let log_entry = format!(
        "=== Local Health Check: {} ===\nQueue Pending: {}\nStale Sessions (>27d): {}\nSelector Failures: {}\nffmpeg: {} | moli: {} | lightpanda: {}\n\n",
        Utc::now().format("%Y-%m-%d %H:%M:%S UTC"),
        report.queue_pending,
        report.stale_sessions,
        report.selector_failures,
        report.has_ffmpeg,
        report.has_moli,
        report.has_lightpanda,
    );

    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.health_log)?;
    file.write_all(log_entry.as_bytes())?;

    Ok(report)
}
