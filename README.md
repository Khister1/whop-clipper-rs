# Whop Clipper (`whop-clipper-rs`)

A low-RAM **Rust + Tauri v2** desktop studio and **MCP stdio server** for 9:16 vertical short-form video clipping, offline transcription, brief compliance checking, and n8n webhook dispatch.

---

### Features
* **Native Desktop Studio (`src-tauri`):** Zero-Electron Tauri v2 / WebKitGTK shell with a 4-pane studio UI (Reels bar, Media/Clips/Brief/Campaigns sidebar, 9:16 Preview + Safe Zone + Fill/Fit/Smart reframe, Timeline + Zoom, Dispatch & n8n panel).
* **Media Pipeline (`ffmpeg` / `ffprobe` / `yt-dlp`):**
  * URL video import (`yt-dlp`) & drag-and-drop local upload
  * Range cutting, multi-clip concat joining, `cropdetect` smart reframe
  * `1080×1920` vertical export (`30/60/120` fps, `-14 LUFS` loudness normalization, stripped metadata/chapters, optional `.srt` subtitle burn-in, `.post.txt` post kit)
* **Offline Speech-to-Text & Hook Scoring:**
  * Supports `whisper-cli` or Python `faster-whisper` (`base.en` int8) to generate `.srt` transcripts
  * Ranks overlapping 15–60s hook candidate windows (`src/highlights.rs`)
* **Automation & Agent Integration:**
  * Embedded `axum` REST + n8n webhook server (`POST /api/n8n/webhook`)
  * Pure-Rust **MCP stdio JSON-RPC 2.0** server (`whop-clipper mcp`)
  * Campaign opportunity scorer (`src/campaigns.rs`) and brief compliance validator (`src/brief.rs`)

---

### Quick Start
```bash
# CLI tests & lint
cargo test
cargo clippy --all-targets -- -D warnings

# Run local server + UI (http://127.0.0.1:8787)
cargo run -- --root . serve --port 8787

# Run native Tauri v2 desktop app
cd src-tauri && cargo run --release

# Run MCP stdio server
cargo run -- --root . mcp
```
