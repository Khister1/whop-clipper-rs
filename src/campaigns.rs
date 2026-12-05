use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Campaign {
    pub id: String,
    pub title: String,
    pub campaign_url: String,
    pub reward_per_thousand_usd: f64,
    pub total_budget_usd: f64,
    pub budget_spent_usd: f64,
    pub budget_spent_delta_usd: f64,
    pub creators_count: u32,
    pub social_platforms: Vec<String>,
    pub requires_application: bool,
    pub is_verified: bool,
    #[serde(default)]
    pub rules_summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoredCampaign {
    #[serde(flatten)]
    pub campaign: Campaign,
    pub budget_left_usd: f64,
    pub estimated_views_remaining: u64,
    pub money_left_per_clipper_usd: f64,
    pub opportunity_score: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CampaignFilter {
    pub min_cpm: Option<f64>,
    pub min_budget_left: Option<f64>,
    pub platform: Option<String>,
    pub no_application_only: Option<bool>,
}

pub fn score_campaign(c: Campaign) -> ScoredCampaign {
    let budget_left = (c.total_budget_usd - c.budget_spent_usd).max(0.0);
    let est_views = if c.reward_per_thousand_usd > 0.0 {
        ((budget_left / c.reward_per_thousand_usd) * 1000.0) as u64
    } else {
        0
    };
    let clippers = c.creators_count.max(1) as f64;
    let money_per_clipper = budget_left / clippers;
    // Higher CPM + active burn rate + higher budget per clipper = stronger opportunity
    let burn_bonus = if c.budget_spent_delta_usd > 0.0 { 1.2 } else { 0.85 };
    let app_bonus = if c.requires_application { 0.9 } else { 1.1 };
    let score = ((c.reward_per_thousand_usd * 25.0) + money_per_clipper.min(100.0)) * burn_bonus * app_bonus;

    ScoredCampaign {
        campaign: c,
        budget_left_usd: (budget_left * 100.0).round() / 100.0,
        estimated_views_remaining: est_views,
        money_left_per_clipper_usd: (money_per_clipper * 100.0).round() / 100.0,
        opportunity_score: (score * 10.0).round() / 10.0,
    }
}

pub fn load_campaigns(root: &Path) -> Result<Vec<Campaign>> {
    let path = root.join("data").join("campaigns.json");
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let list: Vec<Campaign> = serde_json::from_str(&raw)?;
    Ok(list)
}

pub fn save_campaigns(root: &Path, campaigns: &[Campaign]) -> Result<()> {
    let data_dir = root.join("data");
    std::fs::create_dir_all(&data_dir)?;
    let path = data_dir.join("campaigns.json");
    std::fs::write(path, serde_json::to_string_pretty(campaigns)?)?;
    Ok(())
}

pub fn query_campaigns(root: &Path, filter: &CampaignFilter) -> Result<Vec<ScoredCampaign>> {
    let mut scored: Vec<ScoredCampaign> = load_campaigns(root)?
        .into_iter()
        .map(score_campaign)
        .filter(|s| {
            if let Some(min_cpm) = filter.min_cpm {
                if s.campaign.reward_per_thousand_usd < min_cpm {
                    return false;
                }
            }
            if let Some(min_left) = filter.min_budget_left {
                if s.budget_left_usd < min_left {
                    return false;
                }
            }
            if let Some(ref plat) = filter.platform {
                let p_low = plat.to_lowercase();
                if !p_low.is_empty()
                    && !s
                        .campaign
                        .social_platforms
                        .iter()
                        .any(|p| p.to_lowercase().contains(&p_low))
                {
                    return false;
                }
            }
            !(filter.no_application_only == Some(true) && s.campaign.requires_application)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.opportunity_score
            .partial_cmp(&a.opportunity_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(scored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_opportunity_and_views_remaining() {
        let c = Campaign {
            id: "c1".into(),
            title: "Podcast Clips".into(),
            campaign_url: "https://whop.com/content-rewards/c1".into(),
            reward_per_thousand_usd: 2.0,
            total_budget_usd: 1000.0,
            budget_spent_usd: 400.0,
            budget_spent_delta_usd: 50.0,
            creators_count: 10,
            social_platforms: vec!["TikTok".into(), "Shorts".into()],
            requires_application: false,
            is_verified: true,
            rules_summary: "Add #podcast".into(),
        };
        let scored = score_campaign(c);
        assert_eq!(scored.budget_left_usd, 600.0);
        assert_eq!(scored.estimated_views_remaining, 300_000);
        assert_eq!(scored.money_left_per_clipper_usd, 60.0);
        assert!(scored.opportunity_score > 100.0);
    }
}
