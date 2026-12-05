use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HighlightCandidate {
    pub start_sec: f64,
    pub end_sec: f64,
    pub duration_sec: f64,
    pub score: f64,
    pub hook_preview: String,
}

#[derive(Debug, Clone)]
struct Cue {
    start_sec: f64,
    end_sec: f64,
    text: String,
}

fn parse_srt_ts(raw: &str) -> Option<f64> {
    let clean = raw.trim().replace(',', ".");
    let parts: Vec<&str> = clean.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let s: f64 = parts[2].parse().ok()?;
    Some(h * 3600.0 + m * 60.0 + s)
}

fn parse_srt_cues(srt: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    for block in srt.split("\n\n") {
        let lines: Vec<&str> = block.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        if let Some(ts_idx) = lines.iter().position(|l| l.contains("-->")) {
            let mut times = lines[ts_idx].split("-->");
            if let (Some(a), Some(b)) = (times.next().and_then(parse_srt_ts), times.next().and_then(parse_srt_ts)) {
                let text = lines[ts_idx + 1..].join(" ");
                if !text.is_empty() {
                    cues.push(Cue { start_sec: a, end_sec: b, text });
                }
            }
        }
    }
    cues
}

fn score_window_text(text: &str, duration_sec: f64) -> f64 {
    let lower = text.to_lowercase();
    let words = lower.split_whitespace().count() as f64;
    let wps = if duration_sec > 0.0 { words / duration_sec } else { 0.0 };

    let mut score = (wps * 12.0).min(45.0);
    if lower.contains('?') {
        score += 18.0;
    }
    for kw in ["why", "how", "secret", "mistake", "never", "always", "truth", "insane", "million", "stop"] {
        if lower.contains(kw) {
            score += 8.0;
        }
    }
    if lower.chars().any(|c| c.is_ascii_digit()) {
        score += 10.0;
    }
    (score.min(100.0) * 10.0).round() / 10.0
}

/// Finds overlapping 15–60s candidate highlight windows from an SRT transcript (Chopify-style).
pub fn find_highlights(srt: &str, min_sec: f64, max_sec: f64) -> Vec<HighlightCandidate> {
    let cues = parse_srt_cues(srt);
    let mut candidates = Vec::new();

    for i in 0..cues.len() {
        let start = cues[i].start_sec;
        let mut combined = String::new();
        for cue in &cues[i..] {
            if !combined.is_empty() {
                combined.push(' ');
            }
            combined.push_str(&cue.text);
            let dur = cue.end_sec - start;
            if dur >= min_sec && dur <= max_sec {
                let score = score_window_text(&combined, dur);
                let preview: String = combined.chars().take(90).collect();
                candidates.push(HighlightCandidate {
                    start_sec: (start * 10.0).round() / 10.0,
                    end_sec: (cue.end_sec * 10.0).round() / 10.0,
                    duration_sec: (dur * 10.0).round() / 10.0,
                    score,
                    hook_preview: preview,
                });
                break;
            }
            if dur > max_sec {
                break;
            }
        }
    }

    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates.truncate(10);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_question_hook_window_from_srt() {
        let srt = "\
1
00:00:00,000 --> 00:00:08,000
Why do 99% of creators miss this secret?

2
00:00:08,000 --> 00:00:18,000
Here is the exact breakdown of how it works in practice.
";
        let hits = find_highlights(srt, 15.0, 60.0);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].score > 50.0);
        assert_eq!(hits[0].start_sec, 0.0);
        assert_eq!(hits[0].end_sec, 18.0);
    }
}
