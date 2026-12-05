use crate::campaigns::{query_campaigns, CampaignFilter};
use crate::config::LocalPaths;
use crate::health::run_health_check;
use crate::highlights::find_highlights;
use crate::reels::{
    cut_clip, ensure_reel_dirs, export_vertical_video, get_reel_summary, list_reels, sanitize_name,
    transcribe_media,
};
use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

fn tool_definitions() -> Value {
    json!([
        {
            "name": "list_reels",
            "description": "List all local Whop Clipper reels",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_reel",
            "description": "Get media, clips, outputs, and brief for a reel",
            "inputSchema": {
                "type": "object",
                "properties": { "reel": { "type": "string" } },
                "required": ["reel"]
            }
        },
        {
            "name": "query_campaigns",
            "description": "List and score tracked Content Rewards campaigns",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "min_cpm": { "type": "number" },
                    "platform": { "type": "string" }
                }
            }
        },
        {
            "name": "cut_clip",
            "description": "Cut a time range from a source video in media/ into clips/",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reel": { "type": "string" },
                    "source_file": { "type": "string" },
                    "in_sec": { "type": "number" },
                    "out_sec": { "type": "number" }
                },
                "required": ["reel", "source_file", "in_sec", "out_sec"]
            }
        },
        {
            "name": "transcribe_media",
            "description": "Transcribe a source video into SRT using local whisper-cli or faster-whisper",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reel": { "type": "string" },
                    "source_file": { "type": "string" }
                },
                "required": ["reel", "source_file"]
            }
        },
        {
            "name": "find_hooks",
            "description": "Rank top viral hook windows from a reel's SRT transcript",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reel": { "type": "string" },
                    "source_file": { "type": "string" }
                },
                "required": ["reel", "source_file"]
            }
        },
        {
            "name": "export_vertical_video",
            "description": "Export 1080x1920 vertical video (-14 LUFS, stripped metadata)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reel": { "type": "string" },
                    "source_file": { "type": "string" },
                    "fps": { "type": "integer" },
                    "fit_mode": { "type": "string" },
                    "burn_captions": { "type": "boolean" }
                },
                "required": ["reel", "source_file"]
            }
        },
        {
            "name": "health_check",
            "description": "Check local queue, stale sessions, and installed media binaries",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn dispatch_tool(paths: &LocalPaths, name: &str, args: &Value) -> Result<Value> {
    match name {
        "list_reels" => Ok(json!(list_reels(&paths.root)?)),
        "get_reel" => {
            let reel = args["reel"].as_str().unwrap_or("default-reel");
            Ok(json!(get_reel_summary(&paths.root, reel)?))
        }
        "query_campaigns" => {
            let filter = CampaignFilter {
                min_cpm: args["min_cpm"].as_f64(),
                platform: args["platform"].as_str().map(str::to_string),
                ..Default::default()
            };
            Ok(json!(query_campaigns(&paths.root, &filter)?))
        }
        "cut_clip" => {
            let reel = args["reel"].as_str().unwrap_or("default-reel");
            let src = args["source_file"].as_str().unwrap_or("");
            let a = args["in_sec"].as_f64().unwrap_or(0.0);
            let b = args["out_sec"].as_f64().unwrap_or(15.0);
            Ok(json!({ "clip_file": cut_clip(&paths.root, reel, src, a, b)? }))
        }
        "transcribe_media" => {
            let reel = args["reel"].as_str().unwrap_or("default-reel");
            let src = args["source_file"].as_str().unwrap_or("");
            Ok(json!({ "srt": transcribe_media(&paths.root, reel, src)? }))
        }
        "find_hooks" => {
            let reel = args["reel"].as_str().unwrap_or("default-reel");
            let src = args["source_file"].as_str().unwrap_or("");
            let reel_dir = ensure_reel_dirs(&paths.root, reel)?;
            let stem = std::path::Path::new(src)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("audio");
            let srt_path = reel_dir
                .join("transcripts")
                .join(format!("{}.srt", sanitize_name(stem)));
            let srt = std::fs::read_to_string(&srt_path).unwrap_or_default();
            Ok(json!(find_highlights(&srt, 15.0, 60.0)))
        }
        "export_vertical_video" => {
            let reel = args["reel"].as_str().unwrap_or("default-reel");
            let src = args["source_file"].as_str().unwrap_or("");
            let fps = args["fps"].as_u64().unwrap_or(60) as u32;
            let fit = args["fit_mode"].as_str().unwrap_or("fill");
            let burn = args["burn_captions"].as_bool().unwrap_or(false);
            Ok(json!({
                "output_file": export_vertical_video(&paths.root, reel, src, fps, fit, burn)?
            }))
        }
        "health_check" => Ok(json!(run_health_check(paths)?)),
        _ => anyhow::bail!("unknown tool: {name}"),
    }
}

/// Runs a pure-Rust MCP stdio JSON-RPC 2.0 server (`whop-clipper mcp`).
pub fn run_mcp_stdio(paths: &LocalPaths) -> Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let id = req.get("id").cloned();
        let method = req["method"].as_str().unwrap_or("");

        let result = match method {
            "initialize" => Some(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "whop-clipper-mcp", "version": "0.1.0" }
            })),
            "tools/list" => Some(json!({ "tools": tool_definitions() })),
            "tools/call" => {
                let name = req["params"]["name"].as_str().unwrap_or("");
                let args = &req["params"]["arguments"];
                match dispatch_tool(paths, name, args) {
                    Ok(val) => Some(json!({
                        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&val)? }]
                    })),
                    Err(err) => Some(json!({
                        "isError": true,
                        "content": [{ "type": "text", "text": format!("{err:#}") }]
                    })),
                }
            }
            _ => None,
        };

        if let (Some(id_val), Some(res_val)) = (id, result) {
            let resp = json!({ "jsonrpc": "2.0", "id": id_val, "result": res_val });
            writeln!(stdout, "{}", serde_json::to_string(&resp)?)?;
            stdout.flush()?;
        }
    }
    Ok(())
}
