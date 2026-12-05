use serde::{Deserialize, Serialize};

/// Campaign brief rules for Whop Content Rewards clipping compliance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CampaignBrief {
    pub campaign_id: String,
    pub required_hashtags: Vec<String>,
    pub required_mentions: Vec<String>,
    pub requires_disclosure: bool,
    pub min_duration_secs: u32,
    pub max_duration_secs: u32,
    pub max_submit_delay_mins: u32,
    pub remaining_budget_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipMetadata {
    pub clip_id: String,
    pub caption: String,
    pub duration_secs: u32,
    pub has_disclosure: bool,
    pub minutes_since_posted: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComplianceReport {
    pub passed: bool,
    pub violations: Vec<String>,
}

/// Validates a clip against Content Rewards campaign brief rules before submission.
pub fn validate_clip_against_brief(clip: &ClipMetadata, brief: &CampaignBrief) -> ComplianceReport {
    let mut violations = Vec::new();
    let caption_lower = clip.caption.to_lowercase();

    if brief.remaining_budget_usd <= 0.0 {
        violations.push("campaign budget is exhausted".to_string());
    }

    if clip.duration_secs < brief.min_duration_secs || clip.duration_secs > brief.max_duration_secs {
        violations.push(format!(
            "duration {}s outside allowed range {}..={}s",
            clip.duration_secs, brief.min_duration_secs, brief.max_duration_secs
        ));
    }

    if clip.minutes_since_posted > brief.max_submit_delay_mins {
        violations.push(format!(
            "posted {}m ago, exceeds {}m submission window",
            clip.minutes_since_posted, brief.max_submit_delay_mins
        ));
    }

    if brief.requires_disclosure && !clip.has_disclosure {
        violations.push("missing required paid-partnership/ad disclosure".to_string());
    }

    for tag in &brief.required_hashtags {
        if !caption_lower.contains(&tag.to_lowercase()) {
            violations.push(format!("missing required hashtag: {tag}"));
        }
    }

    for mention in &brief.required_mentions {
        if !caption_lower.contains(&mention.to_lowercase()) {
            violations.push(format!("missing required mention: {mention}"));
        }
    }

    ComplianceReport {
        passed: violations.is_empty(),
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_missing_hashtag_and_expired_window() {
        let brief = CampaignBrief {
            campaign_id: "camp_1".into(),
            required_hashtags: vec!["#clipping".into()],
            required_mentions: vec!["@creator".into()],
            requires_disclosure: true,
            min_duration_secs: 15,
            max_duration_secs: 60,
            max_submit_delay_mins: 30,
            remaining_budget_usd: 500.0,
        };
        let clip = ClipMetadata {
            clip_id: "clip_1".into(),
            caption: "Check this out @creator".into(),
            duration_secs: 25,
            has_disclosure: true,
            minutes_since_posted: 45,
        };

        let report = validate_clip_against_brief(&clip, &brief);
        assert!(!report.passed);
        assert_eq!(report.violations.len(), 2);
    }
}
