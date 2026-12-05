mod brief;
mod campaigns;
mod config;
mod dispatcher;
mod health;
mod highlights;
mod limiter;
mod mcp;
mod reels;
mod server;

use anyhow::Result;
use clap::{Parser, Subcommand};
use config::LocalPaths;
use dispatcher::{content_rewards_selectors, process_pending_jobs, ClipJob};
use health::run_health_check;
use limiter::SubmissionTracker;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tracing::info;

#[derive(Parser)]
#[command(name = "whop-clipper", version, about = "Local Whop Content Rewards clipping dispatcher")]
struct Cli {
    /// Root workspace directory for local queue, sessions, logs, and receipts
    #[arg(long, default_value = ".")]
    root: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run a single queue dispatch cycle locally
    Once {
        #[arg(long, default_value_t = true)]
        dry_run: bool,
    },
    /// Run continuous local polling loop
    Run {
        #[arg(long, default_value_t = 60)]
        interval_secs: u64,
        #[arg(long, default_value_t = true)]
        dry_run: bool,
    },
    /// Run local health check (replaces whop_weekly_check.sh)
    HealthCheck,
    /// Initialize a sample local queue.json for testing
    InitSample,
    /// Print configured Content Rewards selector map
    Selectors,
    /// Start local visual workspace & n8n webhook HTTP server (zero Electron)
    Serve {
        #[arg(long, default_value_t = 8787)]
        port: u16,
    },
    /// Start native Rust MCP stdio JSON-RPC server
    Mcp,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let paths = LocalPaths::from_root(&cli.root);
    let limiter = SubmissionTracker::default();

    match cli.command {
        Commands::Once { dry_run } => {
            let count = process_pending_jobs(&paths, &limiter, dry_run).await?;
            info!("Cycle complete: processed {count} job(s)");
        }
        Commands::Run {
            interval_secs,
            dry_run,
        } => {
            info!("Starting local Whop Content Rewards dispatcher (interval={interval_secs}s, dry_run={dry_run})");
            loop {
                if let Err(err) = process_pending_jobs(&paths, &limiter, dry_run).await {
                    tracing::error!("Dispatcher cycle error: {err:#}");
                }
                tokio::time::sleep(Duration::from_secs(interval_secs)).await;
            }
        }
        Commands::HealthCheck => {
            let report = run_health_check(&paths)?;
            println!("{report:#?}");
        }
        Commands::InitSample => {
            paths.ensure_dirs()?;
            let sample = vec![ClipJob {
                clip_id: "clip_demo_001".into(),
                account_id: "local_creator_1".into(),
                campaign_id: "content_rewards_demo".into(),
                clip_url: "https://www.tiktok.com/@demo/video/1234567890".into(),
                metadata: None,
                brief: None,
            }];
            std::fs::write(&paths.queue_file, serde_json::to_string_pretty(&sample)?)?;
            println!("Wrote sample queue to {}", paths.queue_file.display());
        }
        Commands::Selectors => {
            for (name, sels) in content_rewards_selectors() {
                println!("{name}: {:?}", sels);
            }
        }
        Commands::Serve { port } => {
            server::serve(paths, Arc::new(limiter), port).await?;
        }
        Commands::Mcp => {
            mcp::run_mcp_stdio(&paths)?;
        }
    }

    Ok(())
}
