#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;
use whop_clipper::{config::LocalPaths, limiter::SubmissionTracker, server};

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let root = std::env::var("WHOP_CLIPPER_ROOT").unwrap_or_else(|_| ".".to_string());
    let paths = LocalPaths::from_root(root);
    let limiter = Arc::new(SubmissionTracker::default());

    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(async move {
            if let Err(err) = server::serve(paths, limiter, 8787).await {
                eprintln!("embedded server error: {err:#}");
            }
        });
    });

    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running Whop Clipper Tauri app");
}
