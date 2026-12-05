use crate::brief::{validate_clip_against_brief, CampaignBrief, ClipMetadata};
use crate::campaigns::{load_campaigns, query_campaigns, save_campaigns, Campaign, CampaignFilter};
use crate::config::LocalPaths;
use crate::dispatcher::{process_pending_jobs, ClipJob, SubmissionReceipt};
use crate::health::run_health_check;
use crate::highlights::find_highlights;
use crate::limiter::{RateCheck, SubmissionTracker};
use crate::reels::{
    cleanup_reel, cut_clip, ensure_reel_dirs, export_vertical_video, get_reel_summary, join_clips,
    list_reels, probe_media, sanitize_name, save_reel_brief, save_uploaded_media, transcribe_media,
    write_post_kit,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State},
    http::{header, Method, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::Arc;
use tracing::info;

const INDEX_HTML: &str = include_str!("../ui/index.html");

#[derive(Clone)]
pub struct AppState {
    pub paths: LocalPaths,
    pub limiter: Arc<SubmissionTracker>,
}

struct AppError(anyhow::Error);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{:#}", self.0) })),
        )
            .into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(err: E) -> Self {
        Self(err.into())
    }
}

#[derive(Serialize)]
struct StatusResponse {
    health: crate::health::HealthReport,
    receipts_count: usize,
}

#[derive(Deserialize)]
struct DispatchRequest {
    #[serde(default = "default_true")]
    dry_run: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
struct ValidateBriefRequest {
    clip: ClipMetadata,
    brief: CampaignBrief,
}

async fn ui_index() -> Html<&'static str> {
    Html(INDEX_HTML)
}

async fn api_status(State(state): State<AppState>) -> Result<Json<StatusResponse>, AppError> {
    let health = run_health_check(&state.paths)?;
    let receipts_count = if state.paths.submissions_dir.exists() {
        std::fs::read_dir(&state.paths.submissions_dir)?
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .count()
    } else {
        0
    };
    Ok(Json(StatusResponse {
        health,
        receipts_count,
    }))
}

async fn api_get_queue(State(state): State<AppState>) -> Result<Json<Vec<ClipJob>>, AppError> {
    state.paths.ensure_dirs()?;
    if !state.paths.queue_file.exists() {
        return Ok(Json(Vec::new()));
    }
    let raw = std::fs::read_to_string(&state.paths.queue_file)?;
    let jobs: Vec<ClipJob> = serde_json::from_str(&raw).unwrap_or_default();
    Ok(Json(jobs))
}

async fn api_add_job(
    State(state): State<AppState>,
    Json(job): Json<ClipJob>,
) -> Result<(StatusCode, Json<ClipJob>), AppError> {
    state.paths.ensure_dirs()?;
    let mut jobs: Vec<ClipJob> = if state.paths.queue_file.exists() {
        let raw = std::fs::read_to_string(&state.paths.queue_file)?;
        serde_json::from_str(&raw).unwrap_or_default()
    } else {
        Vec::new()
    };
    jobs.push(job.clone());
    std::fs::write(&state.paths.queue_file, serde_json::to_string_pretty(&jobs)?)?;
    Ok((StatusCode::CREATED, Json(job)))
}

async fn api_dispatch(
    State(state): State<AppState>,
    Json(req): Json<DispatchRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let processed = process_pending_jobs(&state.paths, &state.limiter, req.dry_run).await?;
    Ok(Json(serde_json::json!({ "processed": processed, "dry_run": req.dry_run })))
}

async fn api_receipts(
    State(state): State<AppState>,
) -> Result<Json<Vec<SubmissionReceipt>>, AppError> {
    state.paths.ensure_dirs()?;
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&state.paths.submissions_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(receipt) = serde_json::from_str::<SubmissionReceipt>(&raw) {
                    out.push(receipt);
                }
            }
        }
    }
    out.sort_by(|a, b| b.submitted_at_utc.cmp(&a.submitted_at_utc));
    Ok(Json(out))
}

async fn api_validate_brief(
    Json(req): Json<ValidateBriefRequest>,
) -> Json<crate::brief::ComplianceReport> {
    Json(validate_clip_against_brief(&req.clip, &req.brief))
}

#[derive(Deserialize)]
struct CreateReelRequest {
    name: String,
}

#[derive(Deserialize)]
struct SaveBriefRequest {
    brief_text: String,
}

#[derive(Deserialize)]
struct ExportRequest {
    source_file: String,
    #[serde(default = "default_fps")]
    fps: u32,
    #[serde(default = "default_fit")]
    fit_mode: String,
    #[serde(default)]
    burn_captions: bool,
}

fn default_fps() -> u32 {
    60
}

fn default_fit() -> String {
    "fill".to_string()
}

#[derive(Deserialize)]
struct ImportUrlRequest {
    url: String,
}

async fn api_list_reels(State(state): State<AppState>) -> Result<Json<Vec<String>>, AppError> {
    Ok(Json(list_reels(&state.paths.root)?))
}

async fn api_create_reel(
    State(state): State<AppState>,
    Json(req): Json<CreateReelRequest>,
) -> Result<(StatusCode, Json<crate::reels::ReelSummary>), AppError> {
    ensure_reel_dirs(&state.paths.root, &req.name)?;
    let summary = get_reel_summary(&state.paths.root, &req.name)?;
    Ok((StatusCode::CREATED, Json(summary)))
}

async fn api_get_reel(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<crate::reels::ReelSummary>, AppError> {
    Ok(Json(get_reel_summary(&state.paths.root, &name)?))
}

async fn api_save_reel_brief(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<SaveBriefRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    save_reel_brief(&state.paths.root, &name, &req.brief_text)?;
    Ok(Json(serde_json::json!({ "saved": true })))
}

async fn api_export_reel(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<ExportRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let root = state.paths.root.clone();
    let reel_copy = name.clone();
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let exported = export_vertical_video(
            &root,
            &reel_copy,
            &req.source_file,
            req.fps,
            &req.fit_mode,
            req.burn_captions,
        )?;
        let _ = write_post_kit(&root, &reel_copy, &exported, "");
        Ok(exported)
    })
    .await??;
    Ok(Json(serde_json::json!({ "output_file": out })))
}

#[derive(Deserialize)]
struct CutRequest {
    source_file: String,
    in_sec: f64,
    out_sec: f64,
}

#[derive(Deserialize)]
struct JoinRequest {
    clip_files: Vec<String>,
}

#[derive(Deserialize)]
struct TranscribeRequest {
    source_file: String,
}

#[derive(Deserialize)]
struct DeleteFileRequest {
    kind: String,
    filename: String,
}

async fn api_cut_clip(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<CutRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let root = state.paths.root.clone();
    let clip = tokio::task::spawn_blocking(move || {
        cut_clip(&root, &name, &req.source_file, req.in_sec, req.out_sec)
    })
    .await??;
    Ok(Json(serde_json::json!({ "clip_file": clip })))
}

async fn api_join_clips(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<JoinRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let root = state.paths.root.clone();
    let joined = tokio::task::spawn_blocking(move || join_clips(&root, &name, &req.clip_files))
        .await??;
    Ok(Json(serde_json::json!({ "clip_file": joined })))
}

async fn api_transcribe(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<TranscribeRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let root = state.paths.root.clone();
    let srt = tokio::task::spawn_blocking(move || {
        transcribe_media(&root, &name, &req.source_file)
    })
    .await??;
    Ok(Json(serde_json::json!({ "srt": srt })))
}

async fn api_probe_file(
    State(state): State<AppState>,
    AxumPath((name, kind, filename)): AxumPath<(String, String, String)>,
) -> Result<Json<crate::reels::MediaProbe>, AppError> {
    let root = state.paths.root.clone();
    let info = tokio::task::spawn_blocking(move || probe_media(&root, &name, &kind, &filename))
        .await??;
    Ok(Json(info))
}

async fn api_open_reference(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let reel_dir = ensure_reel_dirs(&state.paths.root, &name)?;
    let ref_dir = reel_dir.join("reference");
    let _ = std::process::Command::new("xdg-open").arg(&ref_dir).spawn();
    Ok(Json(serde_json::json!({ "opened": ref_dir.display().to_string() })))
}

async fn api_delete_file(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<DeleteFileRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    if !matches!(req.kind.as_str(), "media" | "clips" | "output")
        || req.filename.contains("..")
        || req.filename.contains('/')
    {
        return Ok(Json(serde_json::json!({ "deleted": false })));
    }
    let reel_dir = ensure_reel_dirs(&state.paths.root, &name)?;
    let target = reel_dir.join(&req.kind).join(&req.filename);
    if target.exists() {
        std::fs::remove_file(&target)?;
        return Ok(Json(serde_json::json!({ "deleted": true })));
    }
    Ok(Json(serde_json::json!({ "deleted": false })))
}

async fn api_get_campaigns(
    State(state): State<AppState>,
    Query(filter): Query<CampaignFilter>,
) -> Result<Json<Vec<crate::campaigns::ScoredCampaign>>, AppError> {
    Ok(Json(query_campaigns(&state.paths.root, &filter)?))
}

async fn api_add_campaign(
    State(state): State<AppState>,
    Json(campaign): Json<Campaign>,
) -> Result<(StatusCode, Json<crate::campaigns::ScoredCampaign>), AppError> {
    let mut list = load_campaigns(&state.paths.root)?;
    list.retain(|c| c.id != campaign.id);
    list.push(campaign.clone());
    save_campaigns(&state.paths.root, &list)?;
    Ok((StatusCode::CREATED, Json(crate::campaigns::score_campaign(campaign))))
}

async fn api_seed_campaigns(
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::campaigns::ScoredCampaign>>, AppError> {
    let demo = vec![
        Campaign {
            id: "founder-pod-s4".into(),
            title: "Founder Podcast Clips (S4)".into(),
            campaign_url: "https://whop.com/content-rewards/founder-pod-s4".into(),
            reward_per_thousand_usd: 2.5,
            total_budget_usd: 5000.0,
            budget_spent_usd: 1200.0,
            budget_spent_delta_usd: 240.0,
            creators_count: 18,
            social_platforms: vec!["TikTok".into(), "Shorts".into(), "Reels".into()],
            requires_application: false,
            is_verified: true,
            rules_summary: "15-60s vertical, #founderpod @founder, disclosure required, submit within 30m.".into(),
        },
        Campaign {
            id: "saas-launch-clips".into(),
            title: "SaaS Launch Highlight Pool".into(),
            campaign_url: "https://whop.com/content-rewards/saas-launch".into(),
            reward_per_thousand_usd: 1.75,
            total_budget_usd: 2500.0,
            budget_spent_usd: 450.0,
            budget_spent_delta_usd: 95.0,
            creators_count: 9,
            social_platforms: vec!["TikTok".into(), "X".into()],
            requires_application: false,
            is_verified: true,
            rules_summary: "20-45s vertical, #saasclips @launchapp, no reuploads.".into(),
        },
    ];
    save_campaigns(&state.paths.root, &demo)?;
    Ok(Json(query_campaigns(&state.paths.root, &CampaignFilter::default())?))
}

async fn api_find_highlights(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<TranscribeRequest>,
) -> Result<Json<Vec<crate::highlights::HighlightCandidate>>, AppError> {
    let reel_dir = ensure_reel_dirs(&state.paths.root, &name)?;
    let stem = std::path::Path::new(&req.source_file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let srt_path = reel_dir
        .join("transcripts")
        .join(format!("{}.srt", sanitize_name(stem)));
    if !srt_path.exists() {
        return Ok(Json(Vec::new()));
    }
    let srt = std::fs::read_to_string(&srt_path)?;
    Ok(Json(find_highlights(&srt, 15.0, 60.0)))
}

async fn api_receipts_csv(State(state): State<AppState>) -> Result<Response, AppError> {
    state.paths.ensure_dirs()?;
    let mut csv = String::from("clip_id,account_id,campaign_id,clip_url,status,dry_run,submitted_at_utc\n");
    for entry in std::fs::read_dir(&state.paths.submissions_dir)? {
        let entry = entry?;
        if entry.path().extension().and_then(|s| s.to_str()) == Some("json") {
            if let Ok(raw) = std::fs::read_to_string(entry.path()) {
                if let Ok(r) = serde_json::from_str::<SubmissionReceipt>(&raw) {
                    csv.push_str(&format!(
                        "{},{},{},{},{},{},{}\n",
                        r.clip_id, r.account_id, r.campaign_id, r.clip_url, r.status, r.dry_run, r.submitted_at_utc
                    ));
                }
            }
        }
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (header::CONTENT_DISPOSITION, "attachment; filename=\"whop_receipts.csv\""),
        ],
        csv,
    )
        .into_response())
}

#[derive(Deserialize)]
struct UploadQuery {
    filename: String,
}

async fn api_upload_media(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Query(q): Query<UploadQuery>,
    body: Bytes,
) -> Result<(StatusCode, Json<serde_json::Value>), AppError> {
    let saved = save_uploaded_media(&state.paths.root, &name, &q.filename, &body)?;
    Ok((StatusCode::CREATED, Json(serde_json::json!({ "filename": saved }))))
}

async fn api_fetch_live_campaigns(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, AppError> {
    let out = tokio::task::spawn_blocking(|| {
        std::process::Command::new("timeout")
            .args([
                "20",
                "lightpanda",
                "fetch",
                "--dump",
                "markdown",
                "https://whop.com/content-rewards/",
            ])
            .output()
    })
    .await??;

    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let existing = query_campaigns(&state.paths.root, &CampaignFilter::default())?;
    let fetched = out.status.success() && !stdout.trim().is_empty();
    Ok(Json(serde_json::json!({
        "fetched": fetched,
        "bytes": stdout.len(),
        "campaigns_count": existing.len(),
        "note": if fetched {
            format!("Lightpanda fetched {} bytes from whop.com/content-rewards/", stdout.len())
        } else {
            "Public page gated or offline; use Demo or n8n POST /api/campaigns".to_string()
        }
    })))
}

async fn api_limiter_check(
    State(state): State<AppState>,
    AxumPath(account_id): AxumPath<String>,
) -> Json<serde_json::Value> {
    match state.limiter.check_submission(&account_id) {
        RateCheck::Allowed => Json(serde_json::json!({ "allowed": true })),
        RateCheck::Blocked { reason, wait_seconds } => {
            Json(serde_json::json!({ "allowed": false, "reason": reason, "wait_seconds": wait_seconds }))
        }
    }
}

async fn api_cleanup_reel(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
) -> Result<Json<serde_json::Value>, AppError> {
    let removed = cleanup_reel(&state.paths.root, &name)?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}

async fn api_import_url(
    State(state): State<AppState>,
    AxumPath(name): AxumPath<String>,
    Json(req): Json<ImportUrlRequest>,
) -> Result<Json<serde_json::Value>, AppError> {
    let reel_dir = ensure_reel_dirs(&state.paths.root, &name)?;
    let media_dir = reel_dir.join("media");
    let url = req.url;
    let out = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let output = std::process::Command::new("yt-dlp")
            .args([
                "-f",
                "bv*[ext=mp4]+ba[ext=m4a]/b[ext=mp4]/b",
                "-P",
                media_dir.to_str().unwrap_or("."),
                "-o",
                "%(title).60s.%(ext)s",
                &url,
            ])
            .output()?;
        if !output.status.success() {
            anyhow::bail!("yt-dlp failed: {}", String::from_utf8_lossy(&output.stderr));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    })
    .await??;
    Ok(Json(serde_json::json!({ "imported": true, "log": out })))
}

async fn api_serve_reel_file(
    State(state): State<AppState>,
    AxumPath((name, kind, filename)): AxumPath<(String, String, String)>,
) -> Result<Response, AppError> {
    if !matches!(kind.as_str(), "media" | "clips" | "output")
        || filename.contains("..")
        || filename.contains('/')
    {
        return Ok((StatusCode::BAD_REQUEST, "invalid path").into_response());
    }
    let reel_dir = ensure_reel_dirs(&state.paths.root, &name)?;
    let file_path = reel_dir.join(kind).join(&filename);
    if !file_path.exists() {
        return Ok((StatusCode::NOT_FOUND, "not found").into_response());
    }
    let bytes = tokio::fs::read(&file_path).await?;
    let mime = if filename.ends_with(".mp4") {
        "video/mp4"
    } else if filename.ends_with(".webm") {
        "video/webm"
    } else {
        "application/octet-stream"
    };
    Ok(([(header::CONTENT_TYPE, mime)], bytes).into_response())
}

async fn cors_middleware(req: Request, next: Next) -> Response {
    if req.method() == Method::OPTIONS {
        return (
            StatusCode::NO_CONTENT,
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                (header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, OPTIONS"),
                (header::ACCESS_CONTROL_ALLOW_HEADERS, "content-type"),
            ],
        )
            .into_response();
    }
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*".parse().unwrap());
    headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, POST, OPTIONS".parse().unwrap());
    headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, "content-type".parse().unwrap());
    res
}

pub async fn serve(paths: LocalPaths, limiter: Arc<SubmissionTracker>, port: u16) -> anyhow::Result<()> {
    paths.ensure_dirs()?;
    let state = AppState { paths, limiter };
    let app = Router::new()
        .route("/", get(ui_index))
        .route("/api/status", get(api_status))
        .route("/api/queue", get(api_get_queue))
        .route("/api/jobs", post(api_add_job))
        .route("/api/n8n/webhook", post(api_add_job))
        .route("/api/dispatch", post(api_dispatch))
        .route("/api/receipts", get(api_receipts))
        .route("/api/receipts.csv", get(api_receipts_csv))
        .route("/api/validate-brief", post(api_validate_brief))
        .route("/api/campaigns", get(api_get_campaigns).post(api_add_campaign))
        .route("/api/campaigns/seed", post(api_seed_campaigns))
        .route("/api/campaigns/fetch", post(api_fetch_live_campaigns))
        .route("/api/limiter/:account_id", get(api_limiter_check))
        .route("/api/reels", get(api_list_reels).post(api_create_reel))
        .route("/api/reels/:name", get(api_get_reel))
        .route("/api/reels/:name/upload", post(api_upload_media))
        .route("/api/reels/:name/brief", post(api_save_reel_brief))
        .route("/api/reels/:name/export", post(api_export_reel))
        .route("/api/reels/:name/cut", post(api_cut_clip))
        .route("/api/reels/:name/join", post(api_join_clips))
        .route("/api/reels/:name/transcribe", post(api_transcribe))
        .route("/api/reels/:name/highlights", post(api_find_highlights))
        .route("/api/reels/:name/probe/:kind/:filename", get(api_probe_file))
        .route("/api/reels/:name/open-reference", post(api_open_reference))
        .route("/api/reels/:name/delete", post(api_delete_file))
        .route("/api/reels/:name/cleanup", post(api_cleanup_reel))
        .route("/api/reels/:name/import-url", post(api_import_url))
        .route("/api/reels/:name/file/:kind/:filename", get(api_serve_reel_file))
        .layer(DefaultBodyLimit::max(512 * 1024 * 1024))
        .layer(middleware::from_fn(cors_middleware))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    info!("Whop Clipper local UI running at http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
