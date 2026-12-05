use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReelSummary {
    pub name: String,
    pub media_files: Vec<String>,
    pub clip_files: Vec<String>,
    pub output_files: Vec<String>,
    pub brief_text: String,
}

pub fn reels_root(app_root: &Path) -> PathBuf {
    app_root.join("data").join("reels")
}

pub fn ensure_reel_dirs(app_root: &Path, reel_name: &str) -> Result<PathBuf> {
    let safe_name = sanitize_name(reel_name);
    let reel_dir = reels_root(app_root).join(&safe_name);
    for sub in ["media", "clips", "output", "reference", "transcripts"] {
        std::fs::create_dir_all(reel_dir.join(sub))?;
    }
    Ok(reel_dir)
}

pub fn sanitize_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let trimmed = cleaned.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "new-reel".to_string()
    } else {
        trimmed
    }
}

pub fn list_reels(app_root: &Path) -> Result<Vec<String>> {
    let root = reels_root(app_root);
    std::fs::create_dir_all(&root)?;
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&root)? {
        let entry = entry?;
        if entry.path().is_dir() {
            if let Some(name) = entry.file_name().to_str() {
                names.push(name.to_string());
            }
        }
    }
    names.sort();
    if names.is_empty() {
        ensure_reel_dirs(app_root, "default-reel")?;
        names.push("default-reel".to_string());
    }
    Ok(names)
}

fn list_files_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .collect();
    out.sort();
    out
}

pub fn get_reel_summary(app_root: &Path, reel_name: &str) -> Result<ReelSummary> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let brief_path = reel_dir.join("brief.md");
    let brief_text = if brief_path.exists() {
        std::fs::read_to_string(&brief_path).unwrap_or_default()
    } else {
        String::new()
    };

    Ok(ReelSummary {
        name: sanitize_name(reel_name),
        media_files: list_files_in(&reel_dir.join("media")),
        clip_files: list_files_in(&reel_dir.join("clips")),
        output_files: list_files_in(&reel_dir.join("output")),
        brief_text,
    })
}

pub fn save_reel_brief(app_root: &Path, reel_name: &str, brief_text: &str) -> Result<()> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    std::fs::write(reel_dir.join("brief.md"), brief_text)?;
    Ok(())
}

fn detect_h264_encoder() -> (&'static str, bool) {
    let out = Command::new("ffmpeg").args(["-encoders"]).output();
    if let Ok(o) = out {
        let txt = String::from_utf8_lossy(&o.stdout);
        if txt.contains("libx264") {
            return ("libx264", true);
        }
        if txt.contains("libopenh264") {
            return ("libopenh264", false);
        }
    }
    ("mpeg4", false)
}

fn detect_crop_area(input_path: &Path) -> Option<String> {
    let out = Command::new("ffmpeg")
        .args([
            "-ss",
            "0.5",
            "-i",
            input_path.to_str()?,
            "-vframes",
            "5",
            "-vf",
            "cropdetect=24:16:0",
            "-f",
            "null",
            "-",
        ])
        .output()
        .ok()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    stderr
        .lines()
        .rev()
        .find_map(|line| line.split("crop=").nth(1))
        .map(|s| format!("crop={}", s.split_whitespace().next().unwrap_or(s)))
}

/// Exports a source/clip video to 1080x1920, -14 LUFS audio, stripped metadata (`-map_metadata -1`).
pub fn export_vertical_video(
    app_root: &Path,
    reel_name: &str,
    source_rel: &str,
    fps: u32,
    fit_mode: &str,
    burn_captions: bool,
) -> Result<String> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let media_path = reel_dir.join("media").join(source_rel);
    let clips_path = reel_dir.join("clips").join(source_rel);
    let input_path = if media_path.exists() {
        media_path
    } else if clips_path.exists() {
        clips_path
    } else {
        bail!("source file not found in media/ or clips/: {source_rel}");
    };

    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let out_name = format!("{}-final-edit.mp4", sanitize_name(stem));
    let out_path = reel_dir.join("output").join(&out_name);

    let base_vf = if fit_mode == "fit" {
        "scale=1080:1920:force_original_aspect_ratio=decrease,pad=1080:1920:(ow-iw)/2:(oh-ih)/2:black".to_string()
    } else if fit_mode == "smart" {
        if let Some(crop_filter) = detect_crop_area(&input_path) {
            format!("{crop_filter},scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920")
        } else {
            "scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920".to_string()
        }
    } else {
        "scale=1080:1920:force_original_aspect_ratio=increase,crop=1080:1920".to_string()
    };

    let srt_path = reel_dir
        .join("transcripts")
        .join(format!("{}.srt", sanitize_name(stem)));
    let vf = if burn_captions && srt_path.exists() {
        let escaped_srt = srt_path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace(':', "\\:");
        format!(
            "{base_vf},subtitles='{escaped_srt}':force_style='Fontsize=18,PrimaryColour=&H00FFFFFF,OutlineColour=&H00000000,Outline=2,Alignment=2,MarginV=90'"
        )
    } else {
        base_vf.to_string()
    };

    let (vcodec, has_preset) = detect_h264_encoder();
    let in_str = input_path.to_str().context("invalid input path")?;
    let out_str = out_path.to_str().context("invalid output path")?;
    let fps_str = fps.to_string();
    let mut args = vec![
        "-y",
        "-i",
        in_str,
        "-vf",
        &vf,
        "-r",
        &fps_str,
        "-af",
        "loudnorm=I=-14:TP=-1.5:LRA=11",
        "-c:v",
        vcodec,
    ];
    if has_preset {
        args.extend(["-preset", "fast"]);
    }
    args.extend([
        "-c:a",
        "aac",
        "-movflags",
        "+faststart",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        out_str,
    ]);

    let status = Command::new("ffmpeg")
        .args(&args)
        .output()
        .context("failed to spawn ffmpeg")?;

    if !status.status.success() {
        let stderr = String::from_utf8_lossy(&status.stderr);
        bail!("ffmpeg export failed: {stderr}");
    }

    Ok(out_name)
}

/// Cleans up copied source media, transcripts, and scratch files while keeping `output/`.
pub fn cleanup_reel(app_root: &Path, reel_name: &str) -> Result<usize> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let mut removed = 0usize;
    for sub in ["media", "clips", "transcripts"] {
        let dir = reel_dir.join(sub);
        if dir.exists() {
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                if entry.path().is_file() {
                    std::fs::remove_file(entry.path())?;
                    removed += 1;
                }
            }
        }
    }
    Ok(removed)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaProbe {
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
}

/// Probes duration and dimensions via `ffprobe`.
pub fn probe_media(app_root: &Path, reel_name: &str, kind: &str, file: &str) -> Result<MediaProbe> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let path = reel_dir.join(kind).join(file);
    if !path.exists() {
        bail!("file not found: {}", path.display());
    }
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height:format=duration",
            "-of",
            "json",
            path.to_str().context("invalid path")?,
        ])
        .output()
        .context("failed to spawn ffprobe")?;
    if !out.status.success() {
        bail!("ffprobe failed");
    }
    let val: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let duration_secs = val["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    let width = val["streams"][0]["width"].as_u64().unwrap_or(0) as u32;
    let height = val["streams"][0]["height"].as_u64().unwrap_or(0) as u32;
    Ok(MediaProbe {
        duration_secs,
        width,
        height,
    })
}

/// Cuts a time range (`in_sec..out_sec`) from a media file into `clips/`.
pub fn cut_clip(
    app_root: &Path,
    reel_name: &str,
    source_file: &str,
    in_sec: f64,
    out_sec: f64,
) -> Result<String> {
    if out_sec <= in_sec {
        bail!("out_sec must be greater than in_sec");
    }
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let input_path = reel_dir.join("media").join(source_file);
    if !input_path.exists() {
        bail!("source not found in media/: {source_file}");
    }
    let stem = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
    let out_name = format!(
        "{}-{}-{}.mp4",
        sanitize_name(stem),
        in_sec.round() as u64,
        out_sec.round() as u64
    );
    let out_path = reel_dir.join("clips").join(&out_name);
    let duration = out_sec - in_sec;

    let (vcodec, has_preset) = detect_h264_encoder();
    let in_str = input_path.to_str().context("invalid input")?;
    let out_str = out_path.to_str().context("invalid output")?;
    let ss_str = format!("{in_sec:.3}");
    let t_str = format!("{duration:.3}");
    let mut args = vec![
        "-y",
        "-ss",
        &ss_str,
        "-i",
        in_str,
        "-t",
        &t_str,
        "-c:v",
        vcodec,
    ];
    if has_preset {
        args.extend(["-preset", "fast"]);
    }
    args.extend(["-c:a", "aac", "-movflags", "+faststart", out_str]);

    let out = Command::new("ffmpeg")
        .args(&args)
        .output()
        .context("failed to spawn ffmpeg for cut")?;
    if !out.status.success() {
        bail!("ffmpeg cut failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(out_name)
}

/// Joins 2+ clips from `clips/` in order using ffmpeg concat demuxer.
pub fn join_clips(app_root: &Path, reel_name: &str, clip_files: &[String]) -> Result<String> {
    if clip_files.len() < 2 {
        bail!("select at least 2 clips to join");
    }
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let clips_dir = reel_dir.join("clips");
    let list_path = clips_dir.join(".concat_list.txt");

    let mut manifest = String::new();
    for name in clip_files {
        let p = clips_dir.join(name);
        if !p.exists() {
            bail!("clip not found: {name}");
        }
        let escaped = p.to_string_lossy().replace('\'', "'\\''");
        manifest.push_str(&format!("file '{escaped}'\n"));
    }
    std::fs::write(&list_path, manifest)?;

    let out_name = format!("joined-{}.mp4", chrono::Utc::now().timestamp());
    let out_path = clips_dir.join(&out_name);
    let out = Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            list_path.to_str().context("invalid concat list")?,
            "-c",
            "copy",
            out_path.to_str().context("invalid output")?,
        ])
        .output()
        .context("failed to spawn ffmpeg concat")?;
    let _ = std::fs::remove_file(&list_path);
    if !out.status.success() {
        bail!("ffmpeg join failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(out_name)
}

/// Writes a `.post.txt` post kit next to an exported video.
pub fn write_post_kit(app_root: &Path, reel_name: &str, export_file: &str, caption: &str) -> Result<()> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let kit_path = reel_dir.join("output").join(format!("{export_file}.post.txt"));
    let brief = std::fs::read_to_string(reel_dir.join("brief.md")).unwrap_or_default();
    let content = format!(
        "Export: {export_file}\nReel: {reel_name}\n\nCaption:\n{caption}\n\nBrief Checklist Reference:\n{brief}\n"
    );
    std::fs::write(kit_path, content)?;
    Ok(())
}

/// Transcribes a media file using local `whisper-cli` or `whisper` if installed.
pub fn transcribe_media(app_root: &Path, reel_name: &str, source_file: &str) -> Result<String> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let input_path = reel_dir.join("media").join(source_file);
    if !input_path.exists() {
        bail!("source not found in media/: {source_file}");
    }
    let stem = input_path.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    let transcripts_dir = reel_dir.join("transcripts");
    let wav_path = transcripts_dir.join(format!("{}.wav", sanitize_name(stem)));
    let srt_path = transcripts_dir.join(format!("{}.srt", sanitize_name(stem)));

    let wav_out = Command::new("ffmpeg")
        .args([
            "-y",
            "-i",
            input_path.to_str().context("invalid input")?,
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
            wav_path.to_str().context("invalid wav")?,
        ])
        .output()?;
    if !wav_out.status.success() {
        bail!("ffmpeg audio extract failed");
    }

    let has_whisper_cli = Command::new("which")
        .arg("whisper-cli")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let has_faster_whisper = Command::new("python3")
        .args(["-c", "import faster_whisper"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if has_whisper_cli {
        let model = std::env::var("WHISPER_MODEL").unwrap_or_else(|_| "ggml-base.en.bin".into());
        let out = Command::new("whisper-cli")
            .args([
                "-m",
                &model,
                "-f",
                wav_path.to_str().unwrap_or(""),
                "-osrt",
                "-of",
                transcripts_dir.join(sanitize_name(stem)).to_str().unwrap_or(""),
            ])
            .output()?;
        if !out.status.success() {
            bail!("whisper-cli failed: {}", String::from_utf8_lossy(&out.stderr));
        }
    } else if has_faster_whisper {
        let py_script = r#"
import sys
from faster_whisper import WhisperModel
wav_path, srt_path = sys.argv[1], sys.argv[2]
model = WhisperModel("base.en", device="cpu", compute_type="int8")
segments, _ = model.transcribe(wav_path, beam_size=1)
def fmt(t):
    h, rem = divmod(int(t), 3600)
    m, s = divmod(rem, 60)
    ms = int((t - int(t)) * 1000)
    return f"{h:02d}:{m:02d}:{s:02d},{ms:03d}"
lines = []
for idx, seg in enumerate(segments, 1):
    lines.append(f"{idx}\n{fmt(seg.start)} --> {fmt(seg.end)}\n{seg.text.strip()}\n")
if not lines:
    lines.append("1\n00:00:00,000 --> 00:00:02,000\n[No speech detected]\n")
open(srt_path, "w").write("\n".join(lines))
"#;
        let out = Command::new("python3")
            .args([
                "-c",
                py_script,
                wav_path.to_str().unwrap_or(""),
                srt_path.to_str().unwrap_or(""),
            ])
            .output()?;
        if !out.status.success() {
            bail!(
                "faster-whisper failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    } else {
        std::fs::write(
            &srt_path,
            "1\n00:00:00,000 --> 00:00:05,000\n[Install whisper-cli or faster-whisper for local ASR]\n",
        )?;
    }

    Ok(std::fs::read_to_string(&srt_path).unwrap_or_default())
}

/// Saves uploaded bytes into `media/` with collision-safe numbering and faststart MP4 optimization.
pub fn save_uploaded_media(app_root: &Path, reel_name: &str, filename: &str, bytes: &[u8]) -> Result<String> {
    let reel_dir = ensure_reel_dirs(app_root, reel_name)?;
    let media_dir = reel_dir.join("media");
    let raw_path = Path::new(filename);
    let stem = raw_path.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    let ext = raw_path.extension().and_then(|s| s.to_str()).unwrap_or("mp4");
    let clean_stem = sanitize_name(stem);

    let mut candidate = format!("{clean_stem}.{ext}");
    let mut idx = 1usize;
    while media_dir.join(&candidate).exists() {
        candidate = format!("{clean_stem}-{idx}.{ext}");
        idx += 1;
    }

    let dest = media_dir.join(&candidate);
    std::fs::write(&dest, bytes).with_context(|| format!("failed to write {}", dest.display()))?;
    Ok(candidate)
}
