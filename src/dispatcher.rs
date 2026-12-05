use crate::brief::{validate_clip_against_brief, CampaignBrief, ClipMetadata};
use crate::config::LocalPaths;
use crate::limiter::{RateCheck, SubmissionTracker};
use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::path::Path;
use tracing::{info, warn};

/// Queued Content Rewards clip submission job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipJob {
    pub clip_id: String,
    pub account_id: String,
    pub campaign_id: String,
    pub clip_url: String,
    #[serde(default)]
    pub metadata: Option<ClipMetadata>,
    #[serde(default)]
    pub brief: Option<CampaignBrief>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmissionReceipt {
    pub clip_id: String,
    pub account_id: String,
    pub campaign_id: String,
    pub clip_url: String,
    pub status: String,
    pub dry_run: bool,
    pub submitted_at_utc: String,
}

/// Content Rewards selector map (migrated from Python, targeting Content Rewards UI).
pub fn content_rewards_selectors() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        ("submit_button", &["button:has-text(\"Submit Clip\")", "[data-testid=\"submit-clip\"]", "button[type=\"submit\"]"]),
        ("url_input", &["#clip-url-input", "input[name=\"clip_url\"]", "input[placeholder*=\"URL\"]"]),
        ("campaign_select", &["#campaign-select", "select[name=\"campaign\"]", "[data-testid=\"campaign-dropdown\"]"]),
        ("confirm_btn", &["#confirm-submit-btn", "button:has-text(\"Confirm\")", "[type=\"submit\"].primary"]),
    ]
}

fn backup_session_if_present(paths: &LocalPaths, account_id: &str) -> Result<Option<String>> {
    let session_file = paths.sessions_dir.join(format!("{account_id}.crx"));
    if !session_file.exists() {
        return Ok(None);
    }
    let ts = Utc::now().timestamp();
    let backup_path = paths.backups_dir.join(format!("{account_id}_{ts}.crx.bak"));
    std::fs::copy(&session_file, &backup_path)
        .with_context(|| format!("failed to back up session {}", session_file.display()))?;
    Ok(Some(backup_path.display().to_string()))
}

fn write_local_receipt(paths: &LocalPaths, receipt: &SubmissionReceipt) -> Result<()> {
    let out = paths
        .submissions_dir
        .join(format!("{}.json", receipt.clip_id));
    let payload = serde_json::to_string_pretty(receipt)?;
    std::fs::write(&out, payload)
        .with_context(|| format!("failed to write receipt {}", out.display()))?;
    Ok(())
}

/// Processes all pending jobs in `queue.json` locally (no VPS/SFTP).
pub async fn process_pending_jobs(
    paths: &LocalPaths,
    limiter: &SubmissionTracker,
    dry_run: bool,
) -> Result<usize> {
    paths.ensure_dirs()?;
    if !Path::new(&paths.queue_file).exists() {
        info!("No queue file at {}, skipping cycle", paths.queue_file.display());
        return Ok(0);
    }

    let raw = std::fs::read_to_string(&paths.queue_file)
        .with_context(|| format!("failed to read {}", paths.queue_file.display()))?;
    let jobs: Vec<ClipJob> = serde_json::from_str(&raw)
        .with_context(|| format!("invalid JSON in {}", paths.queue_file.display()))?;

    let mut remaining = Vec::new();
    let mut processed = 0usize;

    for job in jobs {
        if let (Some(meta), Some(brief)) = (&job.metadata, &job.brief) {
            let compliance = validate_clip_against_brief(meta, brief);
            if !compliance.passed {
                warn!(
                    "Job {} failed brief compliance: {:?}",
                    job.clip_id, compliance.violations
                );
                remaining.push(job);
                continue;
            }
        }

        match limiter.check_submission(&job.account_id) {
            RateCheck::Blocked { reason, wait_seconds } => {
                warn!(
                    "Job {} throttled for {}: {} (retry in {}s)",
                    job.clip_id, job.account_id, reason, wait_seconds
                );
                remaining.push(job);
                continue;
            }
            RateCheck::Allowed => {}
        }

        if let Some(backup) = backup_session_if_present(paths, &job.account_id)? {
            info!("Session backed up locally: {backup}");
        }

        let receipt = SubmissionReceipt {
            clip_id: job.clip_id.clone(),
            account_id: job.account_id.clone(),
            campaign_id: job.campaign_id.clone(),
            clip_url: job.clip_url.clone(),
            status: if dry_run {
                "dry_run_validated".to_string()
            } else {
                "dispatched_local".to_string()
            },
            dry_run,
            submitted_at_utc: Utc::now().to_rfc3339(),
        };

        write_local_receipt(paths, &receipt)?;
        limiter.record_submission(&job.account_id);
        processed += 1;
        info!(
            "Processed clip {} -> campaign {} (dry_run={})",
            job.clip_id, job.campaign_id, dry_run
        );
    }

    let updated = serde_json::to_string_pretty(&remaining)?;
    std::fs::write(&paths.queue_file, updated)?;
    Ok(processed)
}
