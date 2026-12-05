use rand::Rng;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Decision returned when checking whether an account can submit a clip.
#[derive(Debug, Clone, PartialEq)]
pub enum RateCheck {
    Allowed,
    Blocked {
        reason: String,
        wait_seconds: u64,
    },
}

/// Thread-safe per-account rate limiter migrated from `whop_auto_dispatcher.py`.
#[derive(Debug)]
pub struct SubmissionTracker {
    history: Mutex<HashMap<String, VecDeque<u64>>>,
    pub hourly_cap: usize,
    pub daily_cap: usize,
    pub base_delay_secs: f64,
    pub jitter_stddev_secs: f64,
    pub min_delay_secs: u64,
}

impl Default for SubmissionTracker {
    fn default() -> Self {
        Self {
            history: Mutex::new(HashMap::new()),
            hourly_cap: 15,
            daily_cap: 40,
            base_delay_secs: 480.0,
            jitter_stddev_secs: 120.0,
            min_delay_secs: 360,
        }
    }
}

impl SubmissionTracker {
    fn now_secs() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs()
    }

    fn prune(queue: &mut VecDeque<u64>, now: u64) {
        let cutoff = now.saturating_sub(86_400);
        while let Some(&front) = queue.front() {
            if front < cutoff {
                queue.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn check_submission(&self, account_id: &str) -> RateCheck {
        self.check_submission_at(account_id, Self::now_secs())
    }

    pub fn check_submission_at(&self, account_id: &str, now: u64) -> RateCheck {
        let mut guard = self.history.lock().expect("limiter mutex poisoned");
        let queue = guard.entry(account_id.to_string()).or_default();
        Self::prune(queue, now);

        if queue.len() >= self.daily_cap {
            let wait = queue
                .front()
                .map(|&oldest| (oldest + 86_400).saturating_sub(now))
                .unwrap_or(60);
            return RateCheck::Blocked {
                reason: format!("daily cap reached ({}/{})", queue.len(), self.daily_cap),
                wait_seconds: wait,
            };
        }

        let hour_cutoff = now.saturating_sub(3_600);
        let hourly_count = queue.iter().filter(|&&ts| ts >= hour_cutoff).count();
        if hourly_count >= self.hourly_cap {
            let oldest_in_hour = queue
                .iter()
                .find(|&&ts| ts >= hour_cutoff)
                .copied()
                .unwrap_or(now);
            return RateCheck::Blocked {
                reason: format!("hourly cap reached ({}/{})", hourly_count, self.hourly_cap),
                wait_seconds: (oldest_in_hour + 3_600).saturating_sub(now),
            };
        }

        if let Some(&last_ts) = queue.back() {
            let elapsed = now.saturating_sub(last_ts);
            let jitter: f64 =
                rand::thread_rng().gen_range(-self.jitter_stddev_secs..=self.jitter_stddev_secs);
            let target_delay = (self.base_delay_secs + jitter).max(self.min_delay_secs as f64) as u64;
            if elapsed < target_delay {
                return RateCheck::Blocked {
                    reason: format!("cooldown active ({}s < {}s)", elapsed, target_delay),
                    wait_seconds: target_delay - elapsed,
                };
            }
        }

        RateCheck::Allowed
    }

    pub fn record_submission(&self, account_id: &str) {
        self.record_submission_at(account_id, Self::now_secs());
    }

    pub fn record_submission_at(&self, account_id: &str, now: u64) {
        let mut guard = self.history.lock().expect("limiter mutex poisoned");
        let queue = guard.entry(account_id.to_string()).or_default();
        Self::prune(queue, now);
        queue.push_back(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_cooldown_and_hourly_cap() {
        let tracker = SubmissionTracker::default();
        let t0 = 1_700_000_000;
        assert_eq!(tracker.check_submission_at("acct1", t0), RateCheck::Allowed);
        tracker.record_submission_at("acct1", t0);

        match tracker.check_submission_at("acct1", t0 + 100) {
            RateCheck::Blocked { wait_seconds, .. } => assert!(wait_seconds >= 260),
            RateCheck::Allowed => panic!("expected cooldown block"),
        }

        assert_eq!(
            tracker.check_submission_at("acct1", t0 + 700),
            RateCheck::Allowed
        );
    }
}
