pub mod agent;
pub mod openai_api;
pub mod providers;

pub use providers::ApiConfig;

use crate::providers::{
    api_config_ready, list_provider_statuses, load_api_config, masked_key,
    resolve_effective_provider, save_api_config, ProviderKind,
};
use base64::Engine;
use bytes::Bytes;
use fp_core::{
    add_annotation, add_memory_rule, add_script_style, ai_client_config_path, ceil_1dp,
    clean_path_string, clone_style_from_videos, config_has_fxckstudio, delete_annotation,
    delete_memory_rule, ensure_studio_key, is_allowed_asset_path, list_undo_snapshots,
    merge_mcp_server_config, pop_undo_snapshot, read_annotations, read_edits, read_memory_rules,
    read_script_styles, record_undo_snapshot, resolve_audio_file, resolve_library_ref,
    resolve_tool_bin, save_edits, set_audio_file, set_project_duration,
    update_annotation, BUILTIN_ARCHETYPES, CoreError, FpEdits, LayerEdit, ProjectMeta,
    StudioRoot,
};
use futures_util::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, RwLock};
use tokio_tungstenite::tungstenite::Message;
use walkdir::WalkDir;

const STUDIO_UI_HTML: &str = include_str!("studio_ui.html");

/// Shared MCP JSON-RPC handler injected by `fxckstudio` (which owns
/// the tool dispatcher) so the Studio HTTP server can serve the same
/// `POST /mcp` Streamable HTTP endpoint against the same live state
/// and warm CDP pool as the stdio transport. Returns `None` for
/// notifications (no response expected).
pub type McpHandlerFn = Arc<
    dyn Fn(Value) -> Pin<Box<dyn Future<Output = Option<Value>> + Send>> + Send + Sync,
>;

/// Live MCP client connection status surfaced in the top Studio chrome
/// whenever an AI client (Claude, Cursor, Muse, Antigravity, Codex, etc.)
/// connects via stdio or HTTP `POST /mcp`.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct McpConnectionStatus {
    pub connected: bool,
    pub client_name: Option<String>,
    pub client_version: Option<String>,
    pub transport: String,
    pub tool_calls: u64,
    pub last_tool: Option<String>,
    pub last_seen_ms: Option<u64>,
}

#[derive(Clone)]
pub struct StudioState {
    pub root: Arc<StudioRoot>,
    pub active_project: Arc<RwLock<PathBuf>>,
    pub port: u16,
    pub events: broadcast::Sender<String>,
    /// Warm headless-Chrome pool shared by `POST /api/render`,
    /// `POST /api/qa`, stdio MCP tools, and HTTP `POST /mcp`.
    pub cdp: Arc<fp_render::CdpPool>,
    /// Warm local Qwen3-TTS daemon pool (model hot in VRAM across
    /// `voice_generate` calls; lazily spawned, killed on drop).
    pub tts: Arc<fp_render::voice::QwenTtsPool>,
    /// Optional MCP dispatcher registered by the binary crate after
    /// the port is bound (see [`StudioState::set_mcp_handler`]).
    pub mcp_handler: Arc<RwLock<Option<McpHandlerFn>>>,
    /// Workspace revision counter: bumped on every project-affecting
    /// change (project switch, file write/patch, layer edits, voice
    /// generation, watcher-detected saves). `preview_seek` compares it
    /// against the revision the warm CDP tab was loaded at and skips
    /// the page reload when unchanged (instant warm seeks).
    pub workspace_rev: Arc<AtomicU64>,
    /// Persistent local AI connection key (`fxck_live_...`) shown in
    /// the "Connect Your AI" panel and accepted as an optional Bearer
    /// token on `POST /mcp`.
    pub studio_key: String,
    /// Live MCP connection tracker broadcast to the GUI over WebSockets.
    pub mcp_status: Arc<RwLock<McpConnectionStatus>>,
}

impl StudioState {
    pub fn new(root: StudioRoot, initial_project: PathBuf, port: u16) -> Self {
        let (tx, _) = broadcast::channel(512);
        let studio_key = ensure_studio_key(&root.root_dir);
        Self {
            root: Arc::new(root),
            active_project: Arc::new(RwLock::new(initial_project)),
            port,
            events: tx,
            cdp: Arc::new(fp_render::CdpPool::new()),
            tts: Arc::new(fp_render::voice::QwenTtsPool::new()),
            mcp_handler: Arc::new(RwLock::new(None)),
            workspace_rev: Arc::new(AtomicU64::new(0)),
            studio_key,
            mcp_status: Arc::new(RwLock::new(McpConnectionStatus::default())),
        }
    }

    pub async fn get_mcp_status(&self) -> McpConnectionStatus {
        self.mcp_status.read().await.clone()
    }

    pub async fn record_mcp_activity(
        &self,
        transport: &str,
        client_name: Option<&str>,
        client_version: Option<&str>,
        tool_name: Option<&str>,
    ) {
        let now_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let snapshot = {
            let mut st = self.mcp_status.write().await;
            st.connected = true;
            if !transport.is_empty() {
                st.transport = transport.to_string();
            }
            if let Some(name) = client_name.map(str::trim).filter(|s| !s.is_empty()) {
                st.client_name = Some(name.to_string());
            }
            if let Some(ver) = client_version.map(str::trim).filter(|s| !s.is_empty()) {
                st.client_version = Some(ver.to_string());
            }
            if let Some(t) = tool_name.map(str::trim).filter(|s| !s.is_empty()) {
                st.tool_calls = st.tool_calls.saturating_add(1);
                st.last_tool = Some(t.to_string());
            }
            st.last_seen_ms = Some(now_ms);
            st.clone()
        };
        self.broadcast(json!({
            "type": "mcp_status",
            "status": snapshot
        }));
    }

    pub async fn mark_mcp_disconnected(&self) {
        let snapshot = {
            let mut st = self.mcp_status.write().await;
            st.connected = false;
            st.clone()
        };
        self.broadcast(json!({
            "type": "mcp_status",
            "status": snapshot
        }));
    }

    /// Bump the workspace revision (every project-affecting change
    /// calls this, directly or via [`Self::broadcast_reload`]) and
    /// return the new revision. Revision-aware `preview_seek` reloads
    /// the warm page only when this value changed since its last load.
    pub fn bump_revision(&self) -> u64 {
        self.workspace_rev.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Current workspace revision (0 = nothing changed yet).
    pub fn revision(&self) -> u64 {
        self.workspace_rev.load(Ordering::SeqCst)
    }

    /// Graceful shutdown of every warm pool: headless Chrome and the
    /// Qwen3-TTS GPU daemon are closed, process-tree-killed, reaped,
    /// and their temp profiles removed — zero orphan processes, zero
    /// temp dirs, VRAM back to baseline. Called by every
    /// `fxckstudio` command before exit, on success and error alike.
    pub async fn shutdown(&self) {
        tokio::join!(self.cdp.shutdown(), self.tts.shutdown());
    }

    /// Register the shared MCP dispatcher used by `POST /mcp`.
    pub async fn set_mcp_handler(&self, handler: McpHandlerFn) {
        *self.mcp_handler.write().await = Some(handler);
    }

    /// Dispatch one JSON-RPC request through the registered MCP
    /// handler, if any. `None` means notification/no-handler.
    pub async fn dispatch_mcp(&self, req: Value) -> Option<Value> {
        let handler = self.mcp_handler.read().await.clone();
        match handler {
            Some(h) => h(req).await,
            None => None,
        }
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn project_live_url(&self) -> String {
        format!("http://127.0.0.1:{}/project/index.html?fplive=1", self.port)
    }

    pub async fn get_project_dir(&self) -> PathBuf {
        self.active_project.read().await.clone()
    }

    pub async fn set_project_dir(&self, dir: PathBuf) {
        *self.active_project.write().await = dir;
        self.bump_revision();
        self.broadcast(json!({ "type": "reload", "reason": "switched project" }));
    }

    pub fn broadcast(&self, val: Value) {
        let _ = self.events.send(val.to_string());
    }

    pub fn broadcast_reload(&self, reason: &str) {
        // Every reload-worthy change (project_write/patch, layer
        // edits, voice generation, file-watcher saves) lands here, so
        // bumping the revision here makes the next preview_seek
        // reload the page exactly once.
        self.bump_revision();
        self.broadcast(json!({ "type": "reload", "reason": reason }));
    }

    pub fn broadcast_seek(&self, time_s: f64) {
        self.broadcast(json!({ "type": "seek", "time_s": time_s }));
    }

    pub fn broadcast_activity(&self, message: &str) {
        self.broadcast(json!({ "type": "activity", "message": message }));
    }

    /// Notify the Studio UI that a fresh QA audit landed, without
    /// reloading the preview iframe (the render itself did not change).
    pub fn broadcast_qa_update(&self, passed: bool, lufs: Option<f64>) {
        self.broadcast(json!({
            "type": "qa_update",
            "passed": passed,
            "lufs": lufs
        }));
    }

    /// Notify the Studio UI that the synced audio track was replaced
    /// (e.g. by `audio_mix`), so it reloads the fresh file instead of
    /// playing a stale browser-cached copy under the same filename.
    pub fn broadcast_audio_update(&self, audio_file: &str, lufs: Option<f64>) {
        self.broadcast(json!({
            "type": "audio_update",
            "audio_file": audio_file,
            "lufs": lufs
        }));
    }

    /// Live render progress for the Studio progress bar.
    pub fn broadcast_render_progress(&self, frame: u32, total: u32) {
        let percent = if total > 0 {
            (frame as f64) * 100.0 / (total as f64)
        } else {
            0.0
        };
        self.broadcast(json!({
            "type": "render_progress",
            "frame": frame,
            "total": total,
            "percent": percent
        }));
    }

    /// Ask the Studio UI to open the interactive style picker
    /// (sent when an AI calls `studio_start_short` without a style).
    pub fn broadcast_select_style(&self, category: &str, idea: &str) {
        self.broadcast(json!({
            "type": "select_style",
            "category": category,
            "idea": idea
        }));
    }

    /// Notify the UI that persistent memory rules changed.
    pub fn broadcast_memory_update(&self) {
        self.broadcast(json!({ "type": "memory_update" }));
    }

    pub fn broadcast_step_update(&self, project: &str, step_id: &str, status: &str) {
        self.broadcast(json!({
            "type": "step_update",
            "project": project,
            "step_id": step_id,
            "status": status
        }));
    }
}

pub async fn start_studio_server(mut state: StudioState) -> std::io::Result<SocketAddr> {
    let addr: SocketAddr = ([127, 0, 0, 1], state.port).into();
    let listener = TcpListener::bind(addr).await?;
    let bound = listener.local_addr()?;
    // Point every clone spawned below at the actually-bound port (the
    // requested port may be 0 = ephemeral).
    state.port = bound.port();

    // Lightweight mtime file watcher for instant hot-reload (runs directory
    // walk on the blocking pool so HTTP/WS worker threads never stall).
    let watch_state = state.clone();
    tokio::spawn(async move {
        let mut last_snap: HashMap<PathBuf, SystemTime> = HashMap::new();
        let mut last_dir = PathBuf::new();
        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let dir = watch_state.get_project_dir().await;
            let dir_for_walk = dir.clone();
            let current = tokio::task::spawn_blocking(move || snapshot_mtimes(&dir_for_walk))
                .await
                .unwrap_or_default();
            if dir != last_dir {
                last_snap = current;
                last_dir = dir;
                continue;
            }
            if current != last_snap {
                last_snap = current;
                // `broadcast_reload` already bumps `workspace_rev`.
                watch_state.broadcast_reload("file saved");
            }
        }
    });

    // Main accept loop: peek TCP stream to route WS vs HTTP on a single port
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let st = state.clone();
            tokio::spawn(async move {
                let _ = handle_connection(stream, st).await;
            });
        }
    });

    Ok(bound)
}

fn snapshot_mtimes(dir: &Path) -> HashMap<PathBuf, SystemTime> {
    let mut map = HashMap::new();
    if !dir.is_dir() {
        return map;
    }
    // Exclude top-level `out/` and `qa/`: writing a rendered MP4 or a
    // `qa/report.json` must NOT hot-reload (and visibly restart) the
    // user's live preview iframe. QA updates arrive via `qa_update`.
    for entry in WalkDir::new(dir)
        .max_depth(4)
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 1 && entry.file_type().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    if name == "out" || name == "qa" || name == ".fxck-undo" {
                        return false;
                    }
                }
            }
            true
        })
        .filter_map(|e| e.ok())
    {
        if entry.file_type().is_file() {
            if let Ok(md) = entry.metadata() {
                if let Ok(mt) = md.modified() {
                    map.insert(entry.into_path(), mt);
                }
            }
        }
    }
    map
}

async fn handle_connection(stream: TcpStream, state: StudioState) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut peek_buf = [0u8; 1024];
    let n = stream.peek(&mut peek_buf).await?;
    let head = String::from_utf8_lossy(&peek_buf[..n]).to_ascii_lowercase();

    if head.contains("upgrade: websocket") {
        let ws = tokio_tungstenite::accept_async(stream).await?;
        let (mut write, mut read) = ws.split();
        let mut rx = state.events.subscribe();

        let send_task = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(txt) => {
                        if write.send(Message::Text(txt.into())).await.is_err() {
                            break;
                        }
                    }
                    // Slow consumer lagged behind the broadcast ring:
                    // skip the dropped events and keep streaming
                    // instead of silently ending this client's events.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        });
        while let Some(Ok(_)) = read.next().await {}
        send_task.abort();
        return Ok(());
    }

    let io = TokioIo::new(stream);
    let svc = service_fn(move |req| {
        let st = state.clone();
        async move { Ok::<_, hyper::Error>(handle_http(req, st).await) }
    });
    let _ = http1::Builder::new().serve_connection(io, svc).await;
    Ok(())
}

#[derive(Deserialize)]
struct SwitchBody {
    project: String,
}

#[derive(Deserialize)]
struct NewAnnoBody {
    time_s: f64,
    x_norm: f64,
    y_norm: f64,
    radius_norm: f64,
    note: String,
    layer_hint: Option<String>,
}

/// List skill names under `<root>/skills/` (`<name>/SKILL.md` dirs
/// and bare `<name>.md` files), sorted.
fn list_skill_names(root_dir: &Path) -> Vec<String> {
    let dir = root_dir.join("skills");
    let mut names = Vec::new();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("SKILL.md").is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                names.push(name.to_string());
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            if let Some(stem) = path.file_stem().and_then(|n| n.to_str()) {
                names.push(stem.to_string());
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// Read one skill's Markdown by name (names are slug-validated).
fn read_skill(root_dir: &Path, name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let dir_skill = root_dir.join("skills").join(name).join("SKILL.md");
    if dir_skill.is_file() {
        return std::fs::read_to_string(dir_skill).ok();
    }
    let flat = root_dir.join("skills").join(format!("{name}.md"));
    if flat.is_file() {
        return std::fs::read_to_string(flat).ok();
    }
    None
}

async fn handle_http(req: Request<Incoming>, state: StudioState) -> Response<Full<Bytes>> {
    let method = req.method().clone();
    let raw_path = req.uri().path().to_string();
    let decoded = percent_decode_str(&raw_path).decode_utf8_lossy().to_string();

    if method == http::Method::GET && (decoded == "/" || decoded == "/index.html") {
        return text_resp(StatusCode::OK, "text/html; charset=utf-8", STUDIO_UI_HTML);
    }

    if method == http::Method::GET && decoded == "/api/state" {
        let dir = state.get_project_dir().await;
        let mut meta: Option<ProjectMeta> = state.root.inspect_project_dir(&dir).ok();
        // Surface the resolved (auto-detected) audio track so the Studio
        // UI can drive synced browser playback even when `project.json`
        // has no explicit `audio_file` yet.
        if let Some(m) = meta.as_mut() {
            if m.audio_file.is_none() {
                if let Some(resolved) = resolve_audio_file(&dir, m) {
                    if let Ok(rel) = resolved.strip_prefix(&dir) {
                        m.audio_file =
                            Some(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
            m.path = clean_path_string(&dir);
        }
        // Cache-busting token for the synced <audio> element: the
        // resolved audio file's mtime in ms, or null without audio.
        let audio_mtime_ms: Option<u128> = meta
            .as_ref()
            .and_then(|m| m.audio_file.as_ref())
            .and_then(|rel| {
                std::fs::metadata(dir.join(rel))
                    .ok()
                    .and_then(|md| md.modified().ok())
                    .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis())
            });
        let edits_layer_count = read_edits(&dir).map(|e| e.layers.len()).unwrap_or(0);
        let mcp_status = state.get_mcp_status().await;
        let body = json!({
            "project": meta,
            "preview_url": state.project_live_url(),
            "edits_layer_count": edits_layer_count,
            "audio_mtime_ms": audio_mtime_ms,
            "workspace_rev": state.revision(),
            "mcp_status": mcp_status,
        });
        return json_resp(StatusCode::OK, &body);
    }

    if method == http::Method::GET && decoded == "/api/mcp-status" {
        let mcp_status = state.get_mcp_status().await;
        return json_resp(StatusCode::OK, &json!(mcp_status));
    }

    if method == http::Method::GET && decoded == "/api/projects" {
        let dir = state.get_project_dir().await;
        let projects = state.root.list_projects().unwrap_or_default();
        // Enrich each card with export/QA badges + real visual preview URLs.
        let enriched: Vec<Value> = projects
            .iter()
            .map(|m| {
                let mut v = json!(m);
                let base = PathBuf::from(&m.path);
                let out = base.join("out").join(format!("{}.mp4", m.name));
                v["has_export"] = json!(out.is_file());
                let qa_path = base.join("qa").join("report.json");
                let qa_passed = std::fs::read_to_string(&qa_path)
                    .map(|r| r.contains("\"passed\": true") || r.contains("\"passed\":true"))
                    .unwrap_or(false);
                v["qa_passed"] = json!(qa_passed);
                v["has_qa"] = json!(qa_path.is_file());
                let style_dir = state.root.styles_dir.join(&m.style_id);
                let has_own_img = base.join("qa").join("seek_2_0s.png").is_file()
                    || base.join("qa").join("seek_5_0s.png").is_file()
                    || base.join("qa").join("contact_sheet.png").is_file();
                let preview_img = if has_own_img {
                    Some(format!("/api/projects/{}/preview.jpg", m.name))
                } else if style_dir.join("preview.jpg").is_file() {
                    Some(format!("/api/styles/{}/preview.jpg", m.style_id))
                } else if style_dir.join("preview.png").is_file() {
                    Some(format!("/api/styles/{}/preview.png", m.style_id))
                } else {
                    None
                };
                let preview_vid = if out.is_file() {
                    Some(format!("/api/projects/{}/preview.mp4", m.name))
                } else if style_dir.join("preview.mp4").is_file() {
                    Some(format!("/api/styles/{}/preview.mp4", m.style_id))
                } else {
                    None
                };
                v["preview_image"] = json!(preview_img);
                v["preview_video"] = json!(preview_vid);
                v
            })
            .collect();
        return json_resp(
            StatusCode::OK,
            &json!({
                "projects": enriched,
                "active_project": clean_path_string(&dir),
            }),
        );
    }

    if method == http::Method::GET && decoded == "/api/styles" {
        return match state.root.list_styles() {
            Ok(styles) => {
                let enriched: Vec<Value> = styles
                    .iter()
                    .map(|s| {
                        let mut v = json!(s);
                        let sdir = state.root.styles_dir.join(&s.id);
                        let preview_img = if sdir.join("preview.jpg").is_file() {
                            Some(format!("/api/styles/{}/preview.jpg", s.id))
                        } else if sdir.join("preview.png").is_file() {
                            Some(format!("/api/styles/{}/preview.png", s.id))
                        } else {
                            None
                        };
                        let preview_vid = if sdir.join("preview.mp4").is_file() {
                            Some(format!("/api/styles/{}/preview.mp4", s.id))
                        } else {
                            None
                        };
                        v["preview_image"] = json!(preview_img);
                        v["preview_video"] = json!(preview_vid);
                        v
                    })
                    .collect();
                json_resp(StatusCode::OK, &json!({ "styles": enriched }))
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- GET /api/styles/<id>/preview.(jpg|png|mp4): serve real style previews ----
    if method == http::Method::GET && decoded.starts_with("/api/styles/") {
        let rest = decoded.trim_start_matches("/api/styles/");
        if let Some((style_id, file)) = rest.split_once('/') {
            if matches!(file, "preview.jpg" | "preview.png" | "preview.mp4")
                && !style_id.is_empty()
                && style_id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let full = state.root.styles_dir.join(style_id).join(file);
                if full.is_file() {
                    let range_hdr = req
                        .headers()
                        .get(http::header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.to_string());
                    return serve_file_with_range(full, range_hdr, "public, max-age=3600").await;
                }
            }
        }
        return text_resp(StatusCode::NOT_FOUND, "text/plain", "Preview not found");
    }

    // ---- GET /api/projects/<name>/preview.(jpg|mp4): serve project poster/video ----
    if method == http::Method::GET && decoded.starts_with("/api/projects/") {
        let rest = decoded.trim_start_matches("/api/projects/");
        if let Some((proj_name, file)) = rest.split_once('/') {
            if matches!(file, "preview.jpg" | "preview.mp4")
                && !proj_name.is_empty()
                && proj_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let base = state.root.projects_dir.join(proj_name);
                let target = if file == "preview.mp4" {
                    let p = base.join("out").join(format!("{proj_name}.mp4"));
                    p.is_file().then_some(p)
                } else {
                    ["qa/seek_2_0s.png", "qa/seek_5_0s.png", "qa/contact_sheet.png"]
                        .iter()
                        .map(|r| base.join(r))
                        .find(|p| p.is_file())
                };
                if let Some(full) = target {
                    let range_hdr = req
                        .headers()
                        .get(http::header::RANGE)
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.to_string());
                    return serve_file_with_range(full, range_hdr, "no-store").await;
                }
            }
        }
    }

    if method == http::Method::POST && decoded == "/api/projects/create" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid JSON body: {e}") }),
                )
            }
        };
        let name = parsed
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let style_id = parsed
            .get("style_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let (name, style_id) = match (name, style_id) {
            (Some(n), Some(s)) => (n, s),
            _ => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({
                        "error": "requires non-empty string fields \"name\" and \"style_id\""
                    }),
                )
            }
        };
        return match state.root.create_project(name, style_id) {
            Ok(meta) => {
                let dir = PathBuf::from(&meta.path);
                state.set_project_dir(dir).await;
                state.broadcast_activity(&format!(
                    "Created project {} from style {}",
                    meta.name, meta.style_id
                ));
                json_resp(
                    StatusCode::OK,
                    &json!({
                        "created": meta,
                        "preview_url": state.project_live_url()
                    }),
                )
            }
            Err(e) => {
                let status = if matches!(e, CoreError::AlreadyExists(_)) {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::BAD_REQUEST
                };
                json_resp(status, &json!({ "error": e.to_string() }))
            }
        };
    }

    if method == http::Method::GET && decoded == "/api/mcp-config" {
        let exe = std::env::current_exe()
            .map(|p| clean_path_string(&p))
            .unwrap_or_else(|_| "fxckstudio.exe".to_string());
        let root_clean = clean_path_string(&state.root.root_dir);
        let active_dir = state.get_project_dir().await;
        let active_name = state
            .root
            .inspect_project_dir(&active_dir)
            .map(|m| m.name)
            .unwrap_or_else(|_| "demo-short".to_string());
        let port_str = state.port.to_string();
        let stdio = json!({
            "mcpServers": {
                "fxckstudio": {
                    "command": exe.clone(),
                    "args": [
                        "--root", root_clean.clone(),
                        "serve",
                        "--project", active_name.clone(),
                        "--port", port_str.clone()
                    ]
                }
            }
        });
        let endpoint = format!("http://127.0.0.1:{}/mcp", state.port);
        let openai_endpoint = format!("http://127.0.0.1:{}/v1", state.port);
        let studio_url = format!("http://127.0.0.1:{}/", state.port);
        let connect_uri = format!("fxck://127.0.0.1:{}/mcp?key={}", state.port, state.studio_key);
        let universal_prompt = format!(
            "Connect to my local FxckStudio MCP server to create and edit Shorts live.\n\
             - MCP HTTP Endpoint: {endpoint}\n\
             - OpenAI-Compatible API: {openai_endpoint} (model: fxckstudio-agent)\n\
             - Studio Key (Bearer): {key}\n\
             - Live Preview URL: {studio_url}\n\
             - Autonomous one-call tools: studio_produce_short (full Short in 1 call), studio_run_agent (multi-turn autonomous director), studio_fix_annotations (resolve circled notes in 1 call), studio_provider_status.\n\
             - Direct tools: studio_list_styles, studio_create_project, voice_generate, asset_import, project_patch, preview_contact_sheet, preview_seek, preview_get_annotations, preview_apply_edit, audio_mix, studio_render, studio_qa_audit.\n\
             Use studio_produce_short or studio_run_agent to complete requests end-to-end without stopping halfway.",
            key = state.studio_key,
        );
        let ai_clients = ai_clients_status(&state.root.root_dir);
        let body = json!({
            "exe": exe,
            "root": root_clean,
            "studio_key": state.studio_key,
            "connect_uri": connect_uri,
            "universal_prompt": universal_prompt,
            "ai_clients": ai_clients,
            "claude": stdio.clone(),
            "cursor": stdio.clone(),
            "muse": stdio.clone(),
            "codex": stdio.clone(),
            "opencode": stdio.clone(),
            "antigravity": stdio,
            "http": {
                "endpoint": endpoint,
                "openai_endpoint": openai_endpoint,
                "studio_url": studio_url,
                "key": state.studio_key
            }
        });
        return json_resp(StatusCode::OK, &body);
    }

    // ---- GET /api/preflight: live environment + AI connection health ----
    if method == http::Method::GET && decoded == "/api/preflight" {
        let force_refresh = req
            .uri()
            .query()
            .map(|q| q.contains("refresh=1"))
            .unwrap_or(false);
        let root_dir = state.root.root_dir.clone();
        let port = state.port;
        let studio_key = state.studio_key.clone();
        let report = tokio::task::spawn_blocking(move || {
            build_preflight(&root_dir, port, &studio_key, force_refresh)
        })
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
        return json_resp(StatusCode::OK, &report);
    }

    // ---- POST /api/setup/install-ffmpeg: 1-click portable FFmpeg install into bin/ ----
    if method == http::Method::POST && decoded == "/api/setup/install-ffmpeg" {
        let root_dir = state.root.root_dir.clone();
        let port = state.port;
        let studio_key = state.studio_key.clone();
        state.broadcast_activity("Installing portable FFmpeg into bin/…");
        let res = tokio::task::spawn_blocking(move || install_portable_ffmpeg(&root_dir))
            .await
            .unwrap_or_else(|e| Err(format!("installer task panicked: {e}")));
        return match res {
            Ok(msg) => {
                let pf = tokio::task::spawn_blocking(move || {
                    build_preflight(&state.root.root_dir, port, &studio_key, true)
                })
                .await
                .unwrap_or_else(|_| json!({ "ok": false }));
                json_resp(StatusCode::OK, &json!({ "installed": true, "message": msg, "preflight": pf }))
            }
            Err(e) => json_resp(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": e })),
        };
    }

    // ---- POST /api/setup/connect-ai: 1-click auto-wire Claude / Cursor / Muse ----
    if method == http::Method::POST && decoded == "/api/setup/connect-ai" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid JSON body: {e}") }),
                )
            }
        };
        let client = parsed["client"]
            .as_str()
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_lowercase();
        let dry_run = parsed["dry_run"].as_bool().unwrap_or(false);
        let Some(cfg_path) = ai_client_config_path(&client, &state.root.root_dir) else {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": format!("unsupported client '{client}' (expected claude | cursor | muse)") }),
            );
        };
        let exe = std::env::current_exe()
            .map(|p| clean_path_string(&p))
            .unwrap_or_else(|_| "fxckstudio.exe".to_string());
        let root_clean = clean_path_string(&state.root.root_dir);
        let active_dir = state.get_project_dir().await;
        let active_name = state
            .root
            .inspect_project_dir(&active_dir)
            .map(|m| m.name)
            .unwrap_or_else(|_| "demo-short".to_string());
        let args = vec![
            "--root".to_string(),
            root_clean,
            "serve".to_string(),
            "--project".to_string(),
            active_name,
            "--port".to_string(),
            state.port.to_string(),
        ];
        let existing_raw = std::fs::read_to_string(&cfg_path).ok();
        let merged = match merge_mcp_server_config(existing_raw.as_deref(), &exe, &args) {
            Ok(s) => s,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("existing config could not be merged safely: {e}") }),
                )
            }
        };
        let mut backup_path: Option<String> = None;
        if !dry_run {
            if let Some(parent) = cfg_path.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return json_resp(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &json!({ "error": format!("could not create config directory: {e}") }),
                    );
                }
            }
            if cfg_path.is_file() {
                let bak = cfg_path.with_extension("json.bak");
                if std::fs::copy(&cfg_path, &bak).is_ok() {
                    backup_path = Some(clean_path_string(&bak));
                }
            }
            if let Err(e) = std::fs::write(&cfg_path, &merged) {
                return json_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &json!({ "error": format!("could not write config: {e}") }),
                );
            }
            state.broadcast_activity(&format!("Connected FxckStudio to {client} automatically"));
        }
        let restart_hint = match client.as_str() {
            "claude" => "Restart Claude Desktop — all 21 FxckStudio tools will appear automatically.",
            "cursor" => "Reload Cursor (or toggle MCP in Settings) to activate FxckStudio.",
            _ => "Run `muse --trust-workspace` in this folder to launch with all 21 tools.",
        };
        return json_resp(
            StatusCode::OK,
            &json!({
                "connected": true,
                "dry_run": dry_run,
                "client": client,
                "config_path": clean_path_string(&cfg_path),
                "backup_path": backup_path,
                "restart_hint": restart_hint,
                "ai_clients": ai_clients_status(&state.root.root_dir),
            }),
        );
    }

    // ---- GET /api/words: active project's word-level caption timings ----
    if method == http::Method::GET && decoded == "/api/words" {
        let dir = state.get_project_dir().await;
        let words_path = dir.join("data").join("words.json");
        let list: Value = std::fs::read_to_string(&words_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .unwrap_or_else(|| json!([]));
        return json_resp(StatusCode::OK, &json!({ "words": list }));
    }

    // ---- GET /api/captions: export active project's captions as SRT, WebVTT, or JSON ----
    if method == http::Method::GET && decoded == "/api/captions" {
        let query = req.uri().query().unwrap_or("");
        let format = query_param(query, "format")
            .unwrap_or_else(|| "srt".to_string())
            .to_ascii_lowercase();
        let max_words: usize = query_param(query, "max_words")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(4)
            .clamp(1, 16);
        let download = query_param(query, "download")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let dir = state.get_project_dir().await;
        let words_path = dir.join("data").join("words.json");
        let timings: Vec<fp_render::voice::WordTiming> = std::fs::read_to_string(&words_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        let project_slug = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("captions");
        match format.as_str() {
            "vtt" | "webvtt" => {
                let vtt = fp_render::voice::word_timings_to_vtt(&timings, max_words);
                let mut builder = Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "text/vtt; charset=utf-8")
                    .header("Cache-Control", "no-store");
                if download {
                    builder = builder.header(
                        "Content-Disposition",
                        format!("attachment; filename=\"{project_slug}.vtt\""),
                    );
                }
                return builder.body(Full::new(Bytes::from(vtt))).unwrap();
            }
            "json" => {
                let cues = fp_render::voice::group_word_timings_into_cues(&timings, max_words, 32, 0.45);
                let srt = fp_render::voice::word_timings_to_srt(&timings, max_words);
                let vtt = fp_render::voice::word_timings_to_vtt(&timings, max_words);
                return json_resp(
                    StatusCode::OK,
                    &json!({
                        "word_count": timings.len(),
                        "cue_count": cues.len(),
                        "max_words": max_words,
                        "cues": cues,
                        "srt": srt,
                        "vtt": vtt,
                    }),
                );
            }
            _ => {
                let srt = fp_render::voice::word_timings_to_srt(&timings, max_words);
                let mut builder = Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", "application/x-subrip; charset=utf-8")
                    .header("Cache-Control", "no-store");
                if download {
                    builder = builder.header(
                        "Content-Disposition",
                        format!("attachment; filename=\"{project_slug}.srt\""),
                    );
                }
                return builder.body(Full::new(Bytes::from(srt))).unwrap();
            }
        }
    }

    // ---- POST /api/captions/export: write out/captions.srt and out/captions.vtt ----
    if method == http::Method::POST && decoded == "/api/captions/export" {
        let bytes = req
            .into_body()
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let max_words = parsed["max_words"]
            .as_u64()
            .map(|v| (v as usize).clamp(1, 16))
            .unwrap_or(4);
        let dir = state.get_project_dir().await;
        let words_path = dir.join("data").join("words.json");
        let timings: Vec<fp_render::voice::WordTiming> = std::fs::read_to_string(&words_path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        if timings.is_empty() {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "No word timings found in data/words.json. Generate a voiceover first." }),
            );
        }
        let out_dir = dir.join("out");
        let _ = std::fs::create_dir_all(&out_dir);
        let srt_path = out_dir.join("captions.srt");
        let vtt_path = out_dir.join("captions.vtt");
        let srt = fp_render::voice::word_timings_to_srt(&timings, max_words);
        let vtt = fp_render::voice::word_timings_to_vtt(&timings, max_words);
        let cues = fp_render::voice::group_word_timings_into_cues(&timings, max_words, 32, 0.45);
        if let Err(e) = std::fs::write(&srt_path, &srt) {
            return json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": format!("Failed to write captions.srt: {e}") }),
            );
        }
        if let Err(e) = std::fs::write(&vtt_path, &vtt) {
            return json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": format!("Failed to write captions.vtt: {e}") }),
            );
        }
        state.broadcast_activity(&format!(
            "Exported {} caption cues to out/captions.srt and out/captions.vtt",
            cues.len()
        ));
        let proj_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("project")
            .to_string();
        let _ = fp_core::ledger::record_run(
            &state.root.root_dir,
            fp_core::ledger::RunRecord::new(
                "captions",
                proj_name,
                "ok",
                0,
                format!("Exported {} cues (.srt + .vtt)", cues.len()),
                Some(clean_path_string(&srt_path)),
                json!({ "cue_count": cues.len(), "word_count": timings.len() }),
            ),
        );
        return json_resp(
            StatusCode::OK,
            &json!({
                "ok": true,
                "cue_count": cues.len(),
                "word_count": timings.len(),
                "srt_path": clean_path_string(&srt_path),
                "vtt_path": clean_path_string(&vtt_path),
            }),
        );
    }

    // ---- GET /api/runs & DELETE /api/runs: persistent production ledger ----
    if method == http::Method::GET && decoded == "/api/runs" {
        let query = req.uri().query().unwrap_or("");
        let project = query_param(query, "project");
        let kind = query_param(query, "kind");
        let limit: usize = query_param(query, "limit")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(50)
            .clamp(1, 500);
        let runs = fp_core::ledger::list_runs(
            &state.root.root_dir,
            project.as_deref(),
            kind.as_deref(),
            limit,
        );
        let summary = fp_core::ledger::summarize_runs(&runs);
        return json_resp(
            StatusCode::OK,
            &json!({
                "runs": runs,
                "summary": summary,
            }),
        );
    }
    if method == http::Method::DELETE && decoded == "/api/runs" {
        return match fp_core::ledger::clear_runs(&state.root.root_dir) {
            Ok(cleared) => {
                state.broadcast_activity(&format!("Cleared {cleared} entries from run history"));
                json_resp(StatusCode::OK, &json!({ "ok": true, "cleared": cleared }))
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- GET /api/assets: project assets + built-in SFX soundboard ----
    if method == http::Method::GET && decoded == "/api/assets" {
        let dir = state.get_project_dir().await;
        let assets_dir = dir.join("assets");
        let mut project_assets = Vec::new();
        if assets_dir.is_dir() {
            for entry in WalkDir::new(&assets_dir)
                .max_depth(3)
                .into_iter()
                .filter_map(|e| e.ok())
            {
                if entry.file_type().is_file() {
                    let p = entry.path();
                    let rel = p
                        .strip_prefix(&dir)
                        .unwrap_or(p)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    project_assets.push(json!({
                        "path": rel,
                        "preview_url": format!("/project/{rel}"),
                        "size": entry.metadata().map(|m| m.len()).unwrap_or(0),
                        "ext": ext,
                    }));
                }
            }
        }
        let sfx_dir = state.root.sfx_dir();
        let mut sfx = Vec::new();
        if sfx_dir.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(&sfx_dir)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.is_file())
                .collect();
            entries.sort();
            for p in entries {
                let name = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let duration_s = std::fs::read(&p)
                    .ok()
                    .and_then(|b| fp_render::voice::wav_duration_s_from_bytes(&b));
                sfx.push(json!({
                    "name": name.trim_end_matches(".wav"),
                    "file": name,
                    "ref": format!("@sfx/{name}"),
                    "url": format!("/api/sfx/{name}"),
                    "size": std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
                    "duration_s": duration_s,
                }));
            }
        }
        return json_resp(
            StatusCode::OK,
            &json!({ "project_assets": project_assets, "sfx": sfx }),
        );
    }

    // ---- GET /api/sfx/<name>: stream built-in SFX for UI soundboard preview ----
    if method == http::Method::GET && decoded.starts_with("/api/sfx/") {
        let rel = decoded.trim_start_matches("/api/sfx/");
        let sfx_dir = state.root.sfx_dir();
        if let Ok(full) = fp_core::safe_join(&sfx_dir, rel) {
            let full_read = full.clone();
            if let Ok(Ok(bytes)) =
                tokio::task::spawn_blocking(move || std::fs::read(&full_read)).await
            {
                return Response::builder()
                    .status(StatusCode::OK)
                    .header("Content-Type", guess_mime(&full))
                    .header("Accept-Ranges", "bytes")
                    .header("Access-Control-Allow-Origin", "*")
                    .header("Cache-Control", "no-store")
                    .body(Full::new(Bytes::from(bytes)))
                    .unwrap();
            }
        }
        return text_resp(StatusCode::NOT_FOUND, "text/plain", "SFX not found");
    }

    // ---- POST /api/assets/upload: drag-and-drop media upload into project assets/ ----
    if method == http::Method::POST && decoded == "/api/assets/upload" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid JSON body: {e}") }),
                )
            }
        };
        let filename = parsed["filename"]
            .as_str()
            .or_else(|| parsed["dest_rel"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(filename) = filename else {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "missing filename" }),
            );
        };
        if !is_allowed_asset_path(Path::new(filename)) {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": format!("unsupported media extension: {filename}") }),
            );
        }
        let Some(encoded) = parsed["base64_data"].as_str().filter(|s| !s.trim().is_empty()) else {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "missing base64_data" }),
            );
        };
        let cleaned: String = encoded
            .split_once(',')
            .map(|(h, t)| if h.starts_with("data:") { t } else { encoded })
            .unwrap_or(encoded)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let raw = match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
            Ok(b) => b,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid base64_data: {e}") }),
                )
            }
        };
        let dir = state.get_project_dir().await;
        let dest = match fp_core::safe_join(&dir.join("assets"), filename) {
            Ok(p) => p,
            Err(e) => return json_resp(StatusCode::BAD_REQUEST, &json!({ "error": e.to_string() })),
        };
        if let Some(parent) = dest.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&dest, &raw) {
            return json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": format!("write failed: {e}") }),
            );
        }
        let asset_path = dest
            .strip_prefix(&dir)
            .unwrap_or(&dest)
            .to_string_lossy()
            .replace('\\', "/");
        state.bump_revision();
        state.broadcast_activity(&format!("Uploaded media: {asset_path}"));
        return json_resp(
            StatusCode::OK,
            &json!({
                "asset_path": asset_path,
                "preview_url": format!("/project/{asset_path}"),
                "bytes": raw.len(),
            }),
        );
    }

    // ---- POST /api/voice: synthesize voiceover directly from the Studio UI ----
    if method == http::Method::POST && decoded == "/api/voice" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid JSON body: {e}") }),
                )
            }
        };
        let Some(text) = parsed["text"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "narration text cannot be empty" }),
            );
        };
        let dir = state.get_project_dir().await;
        let backend = parsed["backend"].as_str().unwrap_or("auto").to_string();
        let speaker = parsed["speaker"].as_str().map(|s| s.to_string());
        let instruct = parsed["instruct"].as_str().map(|s| s.to_string());
        let rate = parsed["rate"].as_f64().map(|v| v.round() as i32).unwrap_or(0);
        let update_duration = parsed["update_duration"].as_bool().unwrap_or(true);
        let out_wav = dir.join("audio").join("voice.wav");
        let words_path = dir.join("data").join("words.json");
        state.broadcast_activity("Generating voiceover from Studio UI…");
        let vreq = fp_render::voice::VoiceRequest {
            text: text.to_string(),
            voice_name: speaker.clone(),
            rate,
            out_wav,
            out_words_json: Some(words_path),
            backend,
            speaker,
            language: parsed["language"].as_str().unwrap_or("English").to_string(),
            instruct,
            studio_root: Some(state.root.root_dir.clone()),
        };
        return match fp_render::voice::generate_voice_dispatch(&vreq, Some(&state.tts)).await {
            Ok(report) => {
                let mut body = json!(report);
                if update_duration {
                    let dur = ceil_1dp(report.duration_s);
                    if set_project_duration(&dir, dur).is_ok() {
                        body["project_duration_s"] = json!(dur);
                    }
                }
                state.broadcast_reload("data/words.json");
                let proj_name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("project")
                    .to_string();
                let _ = fp_core::ledger::record_run(
                    &state.root.root_dir,
                    fp_core::ledger::RunRecord::new(
                        "voice",
                        proj_name,
                        "ok",
                        report.elapsed_ms as u64,
                        format!(
                            "Voiceover {:.1}s ({} words, {})",
                            report.duration_s, report.word_count, report.voice_used
                        ),
                        Some(report.output_path.clone()),
                        json!({
                            "backend": report.backend,
                            "duration_s": report.duration_s,
                            "word_count": report.word_count,
                        }),
                    ),
                );
                state.broadcast_activity(&format!(
                    "Voiceover ready ({:.1}s, {} words, {})",
                    report.duration_s, report.word_count, report.voice_used
                ));
                json_resp(StatusCode::OK, &body)
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- POST /api/audio/mix: 1-click two-pass -15 LUFS mix from Studio UI ----
    if method == http::Method::POST && decoded == "/api/audio/mix" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let opts: Value = if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
        };
        let dir = state.get_project_dir().await;
        let voice_file = opts["voice_file"]
            .as_str()
            .and_then(|r| fp_core::safe_join(&dir, r).ok())
            .or_else(|| {
                let p = dir.join("audio").join("voice.wav");
                p.is_file().then_some(p)
            });
        let music_file = opts["music_file"]
            .as_str()
            .and_then(|r| fp_core::safe_join(&dir, r).ok())
            .or_else(|| {
                for cand in ["audio/stems/music.wav", "audio/music.wav"] {
                    let p = dir.join(cand);
                    if p.is_file() {
                        return Some(p);
                    }
                }
                None
            });
        let mut sfx = Vec::new();
        if let Some(arr) = opts["sfx"].as_array() {
            for item in arr {
                if let Some(rel) = item["file"].as_str() {
                    let resolved = if rel.starts_with("@sfx/") || rel.starts_with("@music/") {
                        resolve_library_ref(&state.root.root_dir, rel).ok()
                    } else {
                        fp_core::safe_join(&dir, rel).ok()
                    };
                    if let Some(path) = resolved {
                        sfx.push(fp_render::audio::SfxInput {
                            path,
                            at_s: item["at_s"].as_f64().unwrap_or(0.0),
                            gain_db: item["gain_db"].as_f64().unwrap_or(-3.0),
                        });
                    }
                }
            }
        }
        if voice_file.is_none() && music_file.is_none() && sfx.is_empty() {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "No audio stems found yet — generate a voiceover first." }),
            );
        }
        let target_lufs = opts["target_lufs"].as_f64().unwrap_or(-15.0);
        let duck_music = opts["duck_music"].as_bool().unwrap_or(true);
        let areq = fp_render::audio::AudioMixRequest {
            voice_file,
            music_file,
            sfx,
            music_gain_db: opts["music_gain_db"].as_f64(),
            duck_music,
            target_lufs,
            out_file: dir.join("audio").join("mix.wav"),
        };
        return match fp_render::audio::mix_audio(&areq).await {
            Ok(report) => {
                let _ = set_audio_file(&dir, "audio/mix.wav");
                state.broadcast_audio_update("audio/mix.wav", report.measured_lufs);
                state.broadcast_activity(&format!(
                    "Audio mixed to {:.1} LUFS (audio/mix.wav)",
                    report.target_lufs
                ));
                json_resp(StatusCode::OK, &json!(report))
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- POST /api/open-output: reveal finished MP4 or out/ folder in Explorer ----
    if method == http::Method::POST && decoded == "/api/open-output" {
        let dir = state.get_project_dir().await;
        let mp4 = state
            .root
            .inspect_project_dir(&dir)
            .ok()
            .map(|m| dir.join("out").join(format!("{}.mp4", m.name)))
            .filter(|p| p.is_file());
        let target = mp4.clone().unwrap_or_else(|| {
            let out = dir.join("out");
            if out.is_dir() { out } else { dir.clone() }
        });
        #[cfg(windows)]
        {
            if let Some(ref file) = mp4 {
                let _ = std::process::Command::new("explorer.exe")
                    .arg(format!("/select,{}", clean_path_string(file)))
                    .spawn();
            } else {
                let _ = std::process::Command::new("explorer.exe")
                    .arg(clean_path_string(&target))
                    .spawn();
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(ref file) = mp4 {
                let _ = std::process::Command::new("open")
                    .args(["-R", &clean_path_string(file)])
                    .spawn();
            } else {
                let _ = std::process::Command::new("open")
                    .arg(clean_path_string(&target))
                    .spawn();
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let folder = mp4
                .as_ref()
                .and_then(|f| f.parent().map(PathBuf::from))
                .unwrap_or_else(|| target.clone());
            let _ = std::process::Command::new("xdg-open")
                .arg(clean_path_string(&folder))
                .spawn();
        }
        return json_resp(
            StatusCode::OK,
            &json!({ "opened": clean_path_string(&target), "has_mp4": mp4.is_some() }),
        );
    }

    if method == http::Method::POST && decoded == "/api/switch" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: SwitchBody = match serde_json::from_slice(&bytes) {
            Ok(p) => p,
            Err(e) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", &e.to_string()),
        };
        match state.root.resolve_project(&parsed.project) {
            Ok(dir) => {
                state.set_project_dir(dir.clone()).await;
                let meta: Option<ProjectMeta> = state.root.inspect_project_dir(&dir).ok();
                return json_resp(
                    StatusCode::OK,
                    &json!({
                        "switched": clean_path_string(&dir),
                        "project": meta,
                        "preview_url": state.project_live_url(),
                    }),
                );
            }
            Err(e) => return text_resp(StatusCode::NOT_FOUND, "text/plain", &e.to_string()),
        }
    }

    if method == http::Method::GET && decoded == "/api/qa" {
        let dir = state.get_project_dir().await;
        let qa_path = dir.join("qa").join("report.json");
        if qa_path.is_file() {
            match std::fs::read_to_string(&qa_path) {
                Ok(raw) => match serde_json::from_str::<Value>(&raw) {
                    Ok(v) => return json_resp(StatusCode::OK, &v),
                    Err(_) => {
                        return text_resp(
                            StatusCode::OK,
                            "application/json; charset=utf-8",
                            &raw,
                        )
                    }
                },
                Err(e) => {
                    return text_resp(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "text/plain",
                        &e.to_string(),
                    )
                }
            }
        }
        return json_resp(
            StatusCode::NOT_FOUND,
            &json!({
                "passed": null,
                "error": "no QA report yet",
                "path": clean_path_string(&qa_path),
            }),
        );
    }

    if method == http::Method::GET && decoded == "/api/annotations" {
        let dir = state.get_project_dir().await;
        let list = read_annotations(&dir).unwrap_or_default();
        return json_resp(StatusCode::OK, &json!(list));
    }

    if method == http::Method::POST && decoded == "/api/annotations" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: NewAnnoBody = match serde_json::from_slice(&bytes) {
            Ok(p) => p,
            Err(e) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", &e.to_string()),
        };
        let dir = state.get_project_dir().await;
        match add_annotation(
            &dir,
            parsed.time_s,
            parsed.x_norm,
            parsed.y_norm,
            parsed.radius_norm,
            parsed.note.clone(),
            parsed.layer_hint,
        ) {
            Ok(item) => {
                state.broadcast_activity(&format!("User note @ {:.2}s: {}", item.time_s, item.note));
                return json_resp(StatusCode::OK, &json!(item));
            }
            Err(e) => return text_resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", &e.to_string()),
        }
    }

    if decoded.starts_with("/api/annotations/") {
        let id = decoded.trim_start_matches("/api/annotations/").trim();
        if id.is_empty() {
            return json_resp(StatusCode::BAD_REQUEST, &json!({ "error": "missing annotation id" }));
        }
        let dir = state.get_project_dir().await;
        if method == http::Method::DELETE {
            return match delete_annotation(&dir, id) {
                Ok(true) => {
                    state.broadcast_activity("Removed a Circle-to-Correct note");
                    json_resp(StatusCode::OK, &json!({ "deleted": true, "id": id }))
                }
                Ok(false) => json_resp(StatusCode::NOT_FOUND, &json!({ "error": "annotation not found" })),
                Err(e) => json_resp(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": e.to_string() })),
            };
        }
        if method == http::Method::PATCH {
            let bytes = match req.into_body().collect().await {
                Ok(b) => b.to_bytes(),
                Err(_) => return json_resp(StatusCode::BAD_REQUEST, &json!({ "error": "invalid body" })),
            };
            let parsed: Value = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(e) => return json_resp(StatusCode::BAD_REQUEST, &json!({ "error": format!("invalid JSON: {e}") })),
            };
            let note = parsed.get("note").and_then(|v| v.as_str()).map(|s| s.to_string());
            let resolved = parsed.get("resolved").and_then(|v| v.as_bool());
            return match update_annotation(&dir, id, note, resolved) {
                Ok(Some(item)) => {
                    state.broadcast_activity(&format!("Updated note @ {:.2}s", item.time_s));
                    json_resp(StatusCode::OK, &json!(item))
                }
                Ok(None) => json_resp(StatusCode::NOT_FOUND, &json!({ "error": "annotation not found" })),
                Err(e) => json_resp(StatusCode::INTERNAL_SERVER_ERROR, &json!({ "error": e.to_string() })),
            };
        }
    }

    // ---- GET /api/undo & POST /api/undo: 1-click Undo AI Edit ----
    if method == http::Method::GET && decoded == "/api/undo" {
        let dir = state.get_project_dir().await;
        let list = list_undo_snapshots(&dir);
        let latest = list.last().map(|e| {
            json!({
                "id": e.id,
                "rel_path": e.rel_path,
                "label": e.label,
                "created_at": e.created_at,
            })
        });
        return json_resp(StatusCode::OK, &json!({ "count": list.len(), "latest": latest }));
    }

    if method == http::Method::POST && decoded == "/api/undo" {
        let dir = state.get_project_dir().await;
        return match pop_undo_snapshot(&dir) {
            Ok(Some((entry, remaining))) => {
                state.broadcast_reload(&entry.rel_path);
                state.broadcast_activity(&format!("Undid: {} ({})", entry.label, entry.rel_path));
                json_resp(
                    StatusCode::OK,
                    &json!({
                        "undone": true,
                        "rel_path": entry.rel_path,
                        "label": entry.label,
                        "remaining": remaining,
                    }),
                )
            }
            Ok(None) => json_resp(StatusCode::OK, &json!({ "undone": false, "remaining": 0 })),
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    if method == http::Method::GET && decoded == "/api/edits" {
        let dir = state.get_project_dir().await;
        let edits = read_edits(&dir).unwrap_or_default();
        return json_resp(StatusCode::OK, &json!(edits));
    }

    if method == http::Method::POST && decoded == "/api/edits" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid JSON body: {e}") }),
                )
            }
        };
        let layer_id = parsed
            .get("layer_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let layer_id = match layer_id {
            Some(id) => id.to_string(),
            None => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "requires non-empty string field \"layer_id\"" }),
                )
            }
        };
        let dir = state.get_project_dir().await;
        record_undo_snapshot(&dir, "data/fp-edits.json", &format!("Layer edit ({layer_id})"));
        let mut edits = read_edits(&dir).unwrap_or_default();
        let entry = edits
            .layers
            .entry(layer_id.clone())
            .or_insert_with(LayerEdit::default);
        if let Some(dx) = parsed.get("dx").and_then(|v| v.as_f64()) {
            entry.dx = dx;
        }
        if let Some(dy) = parsed.get("dy").and_then(|v| v.as_f64()) {
            entry.dy = dy;
        }
        if let Some(scale) = parsed.get("scale").and_then(|v| v.as_f64()) {
            entry.scale = scale;
        }
        if let Some(opacity) = parsed.get("opacity").and_then(|v| v.as_f64()) {
            entry.opacity = opacity;
        }
        if let Some(hide) = parsed.get("hide").and_then(|v| v.as_bool()) {
            entry.hide = hide;
        }
        if let Some(obj) = parsed.get("colors").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    entry.colors.insert(k.clone(), s.to_string());
                }
            }
        }
        return match save_edits(&dir, &edits) {
            Ok(()) => {
                let count = edits.layers.len();
                state.broadcast_reload("data/fp-edits.json");
                state.broadcast_activity(&format!(
                    "Layer edit applied: {layer_id} (POST /api/edits)"
                ));
                json_resp(
                    StatusCode::OK,
                    &json!({
                        "updated_layer": layer_id,
                        "edits": edits,
                        "edits_layer_count": count,
                    }),
                )
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- POST /api/projects/duplicate: clone a project into a new workspace copy ----
    if method == http::Method::POST && decoded == "/api/projects/duplicate" {
        let bytes = req
            .into_body()
            .collect()
            .await
            .map(|b| b.to_bytes())
            .unwrap_or_default();
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let new_name = parsed["name"].as_str().unwrap_or("").trim();
        if new_name.is_empty() {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "requires non-empty string field \"name\"" }),
            );
        }
        let source = match parsed["source"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) => s.to_string(),
            None => clean_path_string(&state.get_project_dir().await),
        };
        let switch_after = parsed["switch"].as_bool().unwrap_or(true);
        return match state.root.duplicate_project(&source, new_name) {
            Ok(meta) => {
                if switch_after {
                    let target = std::path::PathBuf::from(&meta.path);
                    state.set_project_dir(target).await;
                    state.broadcast_reload("project.json");
                }
                state.broadcast_activity(&format!("Duplicated project into {}", meta.name));
                json_resp(StatusCode::OK, &json!({ "ok": true, "project": meta }))
            }
            Err(e) => {
                let status = match e {
                    fp_core::CoreError::AlreadyExists(_) => StatusCode::CONFLICT,
                    fp_core::CoreError::NotFound(_) => StatusCode::NOT_FOUND,
                    _ => StatusCode::BAD_REQUEST,
                };
                json_resp(status, &json!({ "error": e.to_string() }))
            }
        };
    }

    if method == http::Method::POST && decoded == "/api/projects/open-path" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "invalid body" }),
                )
            }
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": format!("invalid JSON body: {e}") }),
                )
            }
        };
        let raw_path = parsed
            .get("path")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let raw_path = match raw_path {
            Some(p) => p.to_string(),
            None => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": "requires non-empty string field \"path\"" }),
                )
            }
        };
        let dir = PathBuf::from(&raw_path);
        if !dir.is_dir() {
            return json_resp(
                StatusCode::NOT_FOUND,
                &json!({ "error": format!("not a directory: {raw_path}") }),
            );
        }
        let meta: Option<ProjectMeta> = state.root.inspect_project_dir(&dir).ok();
        state.set_project_dir(dir.clone()).await;
        state.broadcast_activity(&format!(
            "Opened external folder {}",
            clean_path_string(&dir)
        ));
        return json_resp(
            StatusCode::OK,
            &json!({
                "opened": clean_path_string(&dir),
                "project": meta,
                "preview_url": state.project_live_url(),
            }),
        );
    }

    if method == http::Method::POST && decoded == "/api/edits/reset" {
        let dir = state.get_project_dir().await;
        match save_edits(&dir, &FpEdits::default()) {
            Ok(()) => {
                state.broadcast_activity("Reset all layer edits (data/fp-edits.json)");
                state.broadcast_reload("data/fp-edits.json");
                return json_resp(
                    StatusCode::OK,
                    &json!({
                        "reset": true,
                        "colors": {},
                        "layers": {},
                        "edits_layer_count": 0,
                        "project": clean_path_string(&dir),
                    }),
                );
            }
            Err(e) => {
                return text_resp(StatusCode::INTERNAL_SERVER_ERROR, "text/plain", &e.to_string())
            }
        }
    }

    // ---- Persistent AI memory rules (Memory & Skills page + MCP parity) ----
    if method == http::Method::GET && decoded == "/api/memory/rules" {
        return match read_memory_rules(&state.root.root_dir) {
            Ok(rules) => json_resp(StatusCode::OK, &json!({ "rules": rules })),
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }
    if method == http::Method::POST && decoded == "/api/memory/rules" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let rule = parsed["rule"].as_str().unwrap_or("");
        return match add_memory_rule(&state.root.root_dir, rule) {
            Ok(rules) => {
                state.broadcast_memory_update();
                json_resp(StatusCode::OK, &json!({ "rules": rules }))
            }
            Err(e) => json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": e.to_string() }),
            ),
        };
    }
    if method == http::Method::DELETE && decoded.starts_with("/api/memory/rules/") {
        let idx_raw = decoded.trim_start_matches("/api/memory/rules/").trim();
        return match idx_raw.parse::<usize>() {
            Ok(idx) => match delete_memory_rule(&state.root.root_dir, idx) {
                Ok(rules) => {
                    state.broadcast_memory_update();
                    json_resp(StatusCode::OK, &json!({ "rules": rules }))
                }
                Err(e) => json_resp(
                    StatusCode::NOT_FOUND,
                    &json!({ "error": e.to_string() }),
                ),
            },
            Err(_) => json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "rule index must be a number" }),
            ),
        };
    }

    // ---- MCP skills library (Memory & Skills page) ----
    if method == http::Method::GET && decoded == "/api/skills" {
        let names = list_skill_names(&state.root.root_dir);
        let skills: Vec<Value> = names
            .iter()
            .map(|n| json!({ "name": n, "url": format!("/api/skills/{n}") }))
            .collect();
        return json_resp(StatusCode::OK, &json!({ "skills": skills }));
    }
    if method == http::Method::GET && decoded.starts_with("/api/skills/") {
        let name = decoded.trim_start_matches("/api/skills/").trim();
        return match read_skill(&state.root.root_dir, name) {
            Some(content) => json_resp(StatusCode::OK, &json!({ "name": name, "content": content })),
            None => json_resp(
                StatusCode::NOT_FOUND,
                &json!({ "error": format!("skill '{name}' not found") }),
            ),
        };
    }

    // ---- Script archetypes: built-ins + learned creator styles ----
    if method == http::Method::GET && decoded == "/api/script-archetypes" {
        let builtin: Vec<Value> = BUILTIN_ARCHETYPES
            .iter()
            .map(|(id, blurb)| json!({ "id": id, "name": id, "blurb": blurb, "custom": false }))
            .collect();
        let custom = read_script_styles(&state.root.root_dir).unwrap_or_default();
        return json_resp(
            StatusCode::OK,
            &json!({ "builtin": builtin, "custom": custom, "archetypes": builtin }),
        );
    }
    if method == http::Method::POST && decoded == "/api/script-archetypes" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let name = parsed["name"].as_str().unwrap_or("");
        let archetype = parsed["archetype"].as_str().unwrap_or("");
        let transcript = parsed["transcript"].as_str().unwrap_or("");
        return match add_script_style(&state.root.root_dir, name, archetype, transcript) {
            Ok(custom) => json_resp(StatusCode::OK, &json!({ "custom": custom })),
            Err(e) => json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- OpenAI-compatible API (`/v1/models`, `/v1/chat/completions`, `/v1/responses`, `/v1/audio/speech`) ----
    if method == http::Method::OPTIONS
        && (decoded == "/v1/models"
            || decoded == "/v1/chat/completions"
            || decoded == "/v1/responses"
            || decoded == "/v1/audio/speech")
    {
        return crate::openai_api::cors_preflight_response();
    }
    if method == http::Method::GET && decoded == "/v1/models" {
        return crate::openai_api::handle_list_models(&state);
    }
    if method == http::Method::POST && decoded == "/v1/chat/completions" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": { "message": "invalid body", "type": "invalid_request_error" } }),
                )
            }
        };
        return crate::openai_api::handle_chat_completions(&state, &bytes).await;
    }
    if method == http::Method::POST && decoded == "/v1/responses" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": { "message": "invalid body", "type": "invalid_request_error" } }),
                )
            }
        };
        return crate::openai_api::handle_responses(&state, &bytes).await;
    }
    if method == http::Method::POST && decoded == "/v1/audio/speech" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "error": { "message": "invalid body", "type": "invalid_request_error" } }),
                )
            }
        };
        return crate::openai_api::handle_audio_speech(&state, &bytes).await;
    }

    // ---- Live provider status (Codex / Claude / OpenCode / Antigravity / OpenAI / Gemini / Ollama) ----
    if method == http::Method::GET && decoded == "/api/providers" {
        let saved = load_api_config(&state.root.root_dir);
        let saved_for_detect = saved.clone();
        let providers = tokio::task::spawn_blocking(move || {
            list_provider_statuses(&saved_for_detect)
        })
        .await
        .unwrap_or_default();
        let any_ready = providers.iter().any(|p| p.ready);
        return json_resp(
            StatusCode::OK,
            &json!({
                "providers": providers,
                "any_ready": any_ready,
                "configured_provider": saved.provider,
                "openai_endpoint": format!("http://127.0.0.1:{}/v1", state.port),
            }),
        );
    }

    // ---- Single-call end-to-end Short producer ----
    if method == http::Method::POST && decoded == "/api/produce" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let preq: crate::agent::ProduceShortRequest = match serde_json::from_slice(&bytes) {
            Ok(r) => r,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({ "ok": false, "error": format!("invalid produce request: {e}") }),
                )
            }
        };
        return match crate::agent::produce_short_end_to_end(&state, preq).await {
            Ok(v) => json_resp(StatusCode::OK, &v),
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "ok": false, "error": e }),
            ),
        };
    }

    // ---- One-call autonomous Circle-to-Edit annotation fixer ----
    if method == http::Method::POST && decoded == "/api/annotations/fix" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}))
        };
        let provider = parsed["provider"].as_str().map(|s| s.to_string());
        let model = parsed["model"].as_str().map(|s| s.to_string());
        let max_turns = parsed["max_turns"].as_u64().map(|n| n as usize);
        return match crate::agent::fix_annotations_end_to_end(&state, provider, model, max_turns)
            .await
        {
            Ok(v) => json_resp(StatusCode::OK, &v),
            Err(e) => json_resp(
                StatusCode::BAD_GATEWAY,
                &json!({ "ok": false, "error": e }),
            ),
        };
    }

    // ---- Pro Mode API settings (masked keys; stored under .fxckstudio/) ----
    if method == http::Method::GET && decoded == "/api/settings/api" {
        let cfg = load_api_config(&state.root.root_dir);
        return json_resp(
            StatusCode::OK,
            &json!({
                "provider": cfg.provider,
                "model": cfg.model,
                "base_url": cfg.base_url,
                "transport": cfg.transport,
                "max_turns": cfg.max_turns,
                "has_key": !cfg.api_key.trim().is_empty(),
                "api_key_masked": masked_key(&cfg.api_key),
                "ready": api_config_ready(&cfg),
            }),
        );
    }
    if method == http::Method::POST && decoded == "/api/settings/api" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let mut cfg = load_api_config(&state.root.root_dir);
        if let Some(p) = parsed["provider"].as_str() {
            let p_norm = p.trim().to_ascii_lowercase();
            if !p_norm.is_empty() && ProviderKind::parse(&p_norm).is_none() {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({
                        "error": format!(
                            "unsupported provider '{p}' (expected codex | claude | opencode | antigravity | openai | openai-compatible | gemini | ollama)"
                        )
                    }),
                );
            }
            cfg.provider = ProviderKind::parse(&p_norm)
                .map(|k| k.as_str().to_string())
                .unwrap_or(p_norm);
        }
        if let Some(k) = parsed["api_key"].as_str() {
            let k = k.trim();
            // Masked round-trips from the UI keep the stored key.
            if !k.is_empty() && !k.starts_with('•') {
                cfg.api_key = k.to_string();
            }
        }
        if let Some(m) = parsed["model"].as_str() {
            cfg.model = m.trim().to_string();
        }
        if let Some(b) = parsed["base_url"].as_str() {
            cfg.base_url = b.trim().to_string();
        }
        if let Some(t) = parsed["transport"].as_str() {
            let t_norm = t.trim().to_ascii_lowercase();
            if matches!(t_norm.as_str(), "" | "auto" | "api" | "cli") {
                cfg.transport = t_norm;
            }
        }
        if let Some(mt) = parsed["max_turns"].as_u64() {
            cfg.max_turns = Some((mt as usize).clamp(1, 24));
        }
        return match save_api_config(&state.root.root_dir, &cfg) {
            Ok(()) => {
                let mut check_cfg = cfg.clone();
                check_cfg.saved = true;
                json_resp(
                    StatusCode::OK,
                    &json!({
                        "provider": cfg.provider,
                        "model": cfg.model,
                        "base_url": cfg.base_url,
                        "transport": cfg.transport,
                        "max_turns": cfg.max_turns,
                        "has_key": !cfg.api_key.trim().is_empty(),
                        "api_key_masked": masked_key(&cfg.api_key),
                        "ready": api_config_ready(&check_cfg),
                    }),
                )
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- Autonomous Agent / Direct-API Production Runner ----
    if method == http::Method::POST && decoded == "/api/agent/run" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let prompt = parsed["prompt"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("");
        if prompt.is_empty() {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": "prompt cannot be empty" }),
            );
        }
        let requested_provider = parsed["provider"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let requested_model = parsed["model"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let mode = parsed["mode"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let autonomous = parsed["autonomous"].as_bool().unwrap_or(false) || mode == "autonomous";

        let cfg = load_api_config(&state.root.root_dir);
        let eff = if requested_provider.is_none() && cfg.provider.trim().is_empty() {
            Err("No provider selected in Pro API Settings".to_string())
        } else {
            resolve_effective_provider(requested_provider.as_deref(), &cfg)
        };
        if eff.is_err() {
            let ready_providers: Vec<String> = list_provider_statuses(&cfg)
                .into_iter()
                .filter(|p| p.ready)
                .map(|p| p.id)
                .collect();
            return json_resp(
                StatusCode::OK,
                &json!({
                    "ok": false,
                    "needs_key": true,
                    "provider": cfg.provider,
                    "ready_providers": ready_providers,
                    "message": "No AI provider is selected yet. Pick Codex, Claude, OpenCode, Antigravity, OpenAI, Gemini, or Ollama in Pro API Settings (or pass `provider`), or connect via MCP / OpenAI /v1.",
                    "script": null,
                }),
            );
        }

        if autonomous {
            let max_turns = parsed["max_turns"].as_u64().map(|n| n as usize);
            let req = crate::agent::AutonomousAgentRequest {
                prompt: prompt.to_string(),
                provider: requested_provider,
                model: requested_model,
                max_turns,
                system_prompt: parsed["system_prompt"].as_str().map(|s| s.to_string()),
                history: Vec::new(),
            };
            return match crate::agent::run_autonomous_agent(&state, req).await {
                Ok(res) => json_resp(
                    StatusCode::OK,
                    &json!({
                        "ok": res.ok,
                        "needs_key": false,
                        "mode": "autonomous",
                        "provider": res.provider,
                        "model": res.model,
                        "turns": res.turns,
                        "tool_trace": res.tool_trace,
                        "final_message": res.final_message,
                        "project": res.active_project,
                        "usage": res.usage,
                    }),
                ),
                Err(e) => json_resp(
                    StatusCode::BAD_GATEWAY,
                    &json!({
                        "ok": false,
                        "needs_key": false,
                        "error": e,
                        "message": "Autonomous agent run failed. Check provider settings or try another provider.",
                    }),
                ),
            };
        }

        let voice_pref = parsed["voice"].as_str().unwrap_or("").to_ascii_lowercase();
        let voice_backend = if voice_pref.contains("sapi") {
            Some("sapi".to_string())
        } else if !voice_pref.is_empty() {
            Some(voice_pref)
        } else {
            None
        };
        let preq = crate::agent::ProduceShortRequest {
            idea: prompt.to_string(),
            script: parsed["script"].as_str().map(|s| s.to_string()),
            style_id: parsed["style_id"].as_str().map(|s| s.to_string()),
            project_name: parsed["project"].as_str().map(|s| s.to_string()),
            aspect: parsed["aspect"].as_str().map(|s| s.to_string()),
            voice_backend,
            speaker: parsed["speaker"].as_str().map(|s| s.to_string()),
            instruct: parsed["instruct"].as_str().map(|s| s.to_string()),
            provider: requested_provider,
            model: requested_model,
            render: parsed["render"].as_bool(),
            run_qa: parsed["run_qa"].as_bool(),
            capture_format: parsed["capture_format"].as_str().map(|s| s.to_string()),
            workers: parsed["workers"].as_u64().map(|n| n as usize),
        };
        return match crate::agent::produce_short_end_to_end(&state, preq).await {
            Ok(mut v) => {
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("needs_key".to_string(), json!(false));
                }
                json_resp(StatusCode::OK, &v)
            }
            Err(e) => json_resp(
                StatusCode::BAD_GATEWAY,
                &json!({
                    "ok": false,
                    "needs_key": false,
                    "error": e,
                    "message": "Production pipeline failed. Check provider settings or switch to MCP / OpenAI /v1 mode.",
                }),
            ),
        };
    }

    // ---- Style Cloner: reverse-engineer a look from reference MP4s ----
    if method == http::Method::POST && decoded == "/api/styles/clone" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        let name = parsed["name"].as_str().unwrap_or("");
        let mut paths: Vec<String> = Vec::new();
        if let Some(arr) = parsed["video_paths"].as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if !s.trim().is_empty() {
                        paths.push(s.to_string());
                    }
                }
            }
        }
        if paths.is_empty() {
            if let Some(single) = parsed["video_path"].as_str() {
                if !single.trim().is_empty() {
                    paths.push(single.to_string());
                }
            }
        }
        state.broadcast_activity(&format!("Style Cloner: analyzing {} reference video(s)…", paths.len()));
        return match clone_style_from_videos(&state.root, name, &paths) {
            Ok(report) => {
                state.broadcast_activity(&format!(
                    "Style Cloner: created {}",
                    report["style_id"].as_str().unwrap_or("style")
                ));
                json_resp(StatusCode::OK, &report)
            }
            Err(e) => json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- Carousel multi-slide PNG export (one frame per slide) ----
    if method == http::Method::POST && decoded == "/api/carousel/export" {
        let dir = state.get_project_dir().await;
        let meta = match state.root.inspect_project_dir(&dir) {
            Ok(m) => m,
            Err(e) => {
                return json_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &json!({ "error": e.to_string() }),
                )
            }
        };
        if meta.style_id != "carousel" && !meta.style_id.starts_with("carousel") {
            return json_resp(
                StatusCode::BAD_REQUEST,
                &json!({ "error": format!("active project style '{}' is not a carousel style", meta.style_id) }),
            );
        }
        let slides = (meta.duration_s.ceil() as u32).clamp(1, 30);
        let out_dir = dir.join("out").join("carousel");
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            return json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            );
        }
        let url = format!("http://127.0.0.1:{}/project/{}?fplive=1", state.port, meta.entry_html);
        let rev = state.revision();
        let mut written: Vec<Value> = Vec::new();
        for i in 0..slides {
            let t = i as f64;
            match state
                .cdp
                .capture_frame_rev(&url, t, meta.width, meta.height, Some(meta.width), rev)
                .await
            {
                Ok(cap) => {
                    let bytes = match base64::engine::general_purpose::STANDARD.decode(cap.base64.as_bytes()) {
                        Ok(b) => b,
                        Err(e) => {
                            return json_resp(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                &json!({ "error": format!("slide {} decode failed: {e}", i + 1) }),
                            )
                        }
                    };
                    let file = out_dir.join(format!("slide-{}.png", i + 1));
                    if let Err(e) = std::fs::write(&file, &bytes) {
                        return json_resp(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            &json!({ "error": e.to_string() }),
                        );
                    }
                    written.push(json!({
                        "slide": i + 1,
                        "time_s": t,
                        "path": clean_path_string(&file),
                        "bytes": bytes.len(),
                    }));
                }
                Err(e) => {
                    return json_resp(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &json!({ "error": format!("slide {} capture failed: {e}", i + 1) }),
                    )
                }
            }
        }
        state.broadcast_activity(&format!("Carousel export: {} slide PNGs written", written.len()));
        return json_resp(
            StatusCode::OK,
            &json!({ "ok": true, "slides": written, "dir": clean_path_string(&out_dir) }),
        );
    }

    // ---- Streamable HTTP MCP endpoint (POST /mcp) ----
    if decoded == "/mcp" && method == http::Method::OPTIONS {
        return Response::builder()
            .status(StatusCode::OK)
            .header("Access-Control-Allow-Origin", "*")
            .header("Access-Control-Allow-Methods", "POST, OPTIONS")
            .header(
                "Access-Control-Allow-Headers",
                "Content-Type, Authorization, Mcp-Session-Id, mcp-session-id",
            )
            .header("Access-Control-Max-Age", "86400")
            .body(Full::new(Bytes::new()))
            .unwrap();
    }

    if decoded == "/mcp" && method == http::Method::POST {
        // Optional Bearer studio-key verification: local loopback clients
        // without an Authorization header continue to work seamlessly, while
        // clients passing `Authorization: Bearer <key>` must match `studio_key`.
        if let Some(auth) = req
            .headers()
            .get(http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
        {
            let supplied = auth
                .strip_prefix("Bearer ")
                .or_else(|| auth.strip_prefix("bearer "))
                .unwrap_or(auth)
                .trim();
            if supplied != state.studio_key {
                return json_resp(
                    StatusCode::UNAUTHORIZED,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32001, "message": "Invalid FxckStudio key" }
                    }),
                );
            }
        }
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return json_resp(
                    StatusCode::BAD_REQUEST,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": null,
                        "error": { "code": -32700, "message": format!("Parse error: {e}") }
                    }),
                )
            }
        };
        if state.mcp_handler.read().await.is_none() {
            return json_resp(
                StatusCode::SERVICE_UNAVAILABLE,
                &json!({
                    "jsonrpc": "2.0",
                    "id": parsed.get("id").cloned().unwrap_or(Value::Null),
                    "error": {
                        "code": -32000,
                        "message": "MCP handler not registered on this studio server"
                    }
                }),
            );
        }
        return match state.dispatch_mcp(parsed).await {
            Some(resp) => json_resp(StatusCode::OK, &resp),
            None => Response::builder()
                .status(StatusCode::ACCEPTED)
                .header("Access-Control-Allow-Origin", "*")
                .body(Full::new(Bytes::new()))
                .unwrap(),
        };
    }

    // ---- POST /api/render: render the active project via the warm CDP pool ----
    if method == http::Method::POST && decoded == "/api/render" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let opts: Value = if bytes.is_empty() {
            json!({})
        } else {
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(v) => v,
                Err(e) => {
                    return json_resp(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": format!("invalid JSON body: {e}") }),
                    )
                }
            }
        };
        let dir = state.get_project_dir().await;
        let meta = match state.root.inspect_project_dir(&dir) {
            Ok(m) => m,
            Err(e) => {
                return json_resp(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &json!({ "error": e.to_string() }),
                )
            }
        };
        let width = opts["width"].as_u64().map(|v| v as u32).unwrap_or(meta.width);
        let height = opts["height"].as_u64().map(|v| v as u32).unwrap_or(meta.height);
        let fps = opts["fps"].as_u64().map(|v| v as u32).unwrap_or(meta.fps);
        let encoder = opts["encoder"].as_str().unwrap_or("h264_nvenc").to_string();
        let capture_format = opts["capture_format"].as_str().unwrap_or("png").to_string();
        let workers = opts["workers"].as_u64().map(|v| v as usize);
        let out_path = if let Some(rel) = opts["out_file"].as_str() {
            match fp_core::safe_join(&dir, rel) {
                Ok(p) => p,
                Err(e) => {
                    return json_resp(
                        StatusCode::BAD_REQUEST,
                        &json!({ "error": e.to_string() }),
                    )
                }
            }
        } else {
            dir.join("out").join(format!("{}.mp4", meta.name))
        };
        let url = format!(
            "http://127.0.0.1:{}/project/{}?fplive=1",
            state.port, meta.entry_html
        );
        let audio_file = resolve_audio_file(&dir, &meta);
        let (progress_tx, mut progress_rx) =
            tokio::sync::mpsc::unbounded_channel::<(u32, u32)>();
        {
            let fwd = state.clone();
            tokio::spawn(async move {
                while let Some((done, total)) = progress_rx.recv().await {
                    fwd.broadcast_render_progress(done, total);
                }
            });
        }
        state.broadcast_activity(&format!(
            "Rendering {} ({}x{} @ {}fps via {}, capture={}, workers={})",
            meta.name,
            width,
            height,
            fps,
            encoder,
            capture_format,
            fp_render::normalize_workers(workers)
        ));
        return match state
            .cdp
            .render_video(
                &url,
                width,
                height,
                fps,
                meta.duration_s,
                &out_path,
                Some(&encoder),
                audio_file.as_deref(),
                Some(&capture_format),
                workers,
                Some(progress_tx),
            )
            .await
        {
            Ok(report) => {
                let _ = fp_core::ledger::record_run(
                    &state.root.root_dir,
                    fp_core::ledger::RunRecord::new(
                        "render",
                        meta.name.clone(),
                        "ok",
                        report.elapsed_ms as u64,
                        format!(
                            "Rendered {}x{} @ {}fps ({} frames, {})",
                            report.width, report.height, report.fps, report.frames, report.encoder
                        ),
                        Some(report.output_path.clone()),
                        json!({
                            "encoder": report.encoder,
                            "width": report.width,
                            "height": report.height,
                            "fps": report.fps,
                            "frames": report.frames,
                        }),
                    ),
                );
                state.broadcast_activity(&format!(
                    "Render complete: {} ({} ms)",
                    report.output_path, report.elapsed_ms
                ));
                json_resp(StatusCode::OK, &json!(report))
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "error": e.to_string() }),
            ),
        };
    }

    // ---- POST /api/qa: audit the active project's render via fp-qa ----
    if method == http::Method::POST && decoded == "/api/qa" {
        let bytes = match req.into_body().collect().await {
            Ok(b) => b.to_bytes(),
            Err(_) => return text_resp(StatusCode::BAD_REQUEST, "text/plain", "invalid body"),
        };
        let opts: Value = if bytes.is_empty() {
            json!({})
        } else {
            serde_json::from_slice::<Value>(&bytes).unwrap_or_else(|_| json!({}))
        };
        let dir = state.get_project_dir().await;
        let video_path = if let Some(p) = opts["video_path"].as_str() {
            let pb = PathBuf::from(p);
            if pb.is_absolute() {
                pb
            } else {
                match fp_core::safe_join(&dir, p) {
                    Ok(joined) => joined,
                    Err(e) => {
                        return json_resp(
                            StatusCode::BAD_REQUEST,
                            &json!({ "passed": false, "error": e.to_string() }),
                        )
                    }
                }
            }
        } else {
            let fname = state
                .root
                .inspect_project_dir(&dir)
                .map(|m| format!("{}.mp4", m.name))
                .unwrap_or_else(|_| "output.mp4".to_string());
            dir.join("out").join(fname)
        };
        return match fp_qa::audit_video(&video_path).await {
            Ok(report) => {
                let qa_dir = dir.join("qa");
                if std::fs::create_dir_all(&qa_dir).is_ok() {
                    if let Ok(raw) = serde_json::to_string_pretty(&report) {
                        let _ = std::fs::write(qa_dir.join("report.json"), raw);
                    }
                }
                let proj_name = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("project")
                    .to_string();
                let _ = fp_core::ledger::record_run(
                    &state.root.root_dir,
                    fp_core::ledger::RunRecord::new(
                        "qa",
                        proj_name,
                        if report.passed { "ok" } else { "error" },
                        0,
                        format!(
                            "QA {} ({}x{}, {:.1} LUFS)",
                            if report.passed { "passed" } else { "failed" },
                            report.width,
                            report.height,
                            report.integrated_lufs.unwrap_or(0.0)
                        ),
                        Some(report.video_path.clone()),
                        json!({
                            "passed": report.passed,
                            "integrated_lufs": report.integrated_lufs,
                            "issues": report.issues.len(),
                        }),
                    ),
                );
                state.broadcast_qa_update(report.passed, report.integrated_lufs);
                json_resp(StatusCode::OK, &json!(report))
            }
            Err(e) => json_resp(
                StatusCode::INTERNAL_SERVER_ERROR,
                &json!({ "passed": false, "error": e.to_string() }),
            ),
        };
    }

    if method == http::Method::GET && decoded.starts_with("/project/") {
        let range_hdr = req
            .headers()
            .get(http::header::RANGE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let rel = decoded.trim_start_matches("/project/");
        let rel = if rel.is_empty() { "index.html" } else { rel };
        let dir = state.get_project_dir().await;
        if let Ok(full) = fp_core::safe_join(&dir, rel) {
            return serve_file_with_range(full, range_hdr, "no-store").await;
        }
        return text_resp(StatusCode::NOT_FOUND, "text/plain", "Not found");
    }

    text_resp(StatusCode::NOT_FOUND, "text/plain", "Route not found")
}

/// Serve a local file with HTTP `Range` (`206 Partial Content`) support so
/// `<video>` and `<audio>` elements loop and scrub seamlessly without loading
/// the entire file into RAM on partial range requests.
async fn serve_file_with_range(
    full: PathBuf,
    range_hdr: Option<String>,
    cache_control: &'static str,
) -> Response<Full<Bytes>> {
    let mime = guess_mime(&full);
    let full_read = full.clone();
    let res = tokio::task::spawn_blocking(move || -> std::io::Result<(Vec<u8>, Option<(usize, usize, usize)>)> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(&full_read)?;
        let total_u64 = f.metadata()?.len();
        let total = usize::try_from(total_u64).unwrap_or(usize::MAX);
        if let Some(ref rh) = range_hdr {
            if let Some((start, end)) = parse_byte_range(rh, total) {
                let len = end - start + 1;
                f.seek(SeekFrom::Start(start as u64))?;
                let mut buf = vec![0u8; len];
                f.read_exact(&mut buf)?;
                return Ok((buf, Some((start, end, total))));
            }
        }
        let mut buf = Vec::with_capacity(total.min(16 * 1024 * 1024));
        f.read_to_end(&mut buf)?;
        Ok((buf, None))
    })
    .await;

    if let Ok(Ok((bytes, range_info))) = res {
        if let Some((start, end, total)) = range_info {
            return Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header("Content-Type", mime)
                .header("Accept-Ranges", "bytes")
                .header("Content-Range", format!("bytes {start}-{end}/{total}"))
                .header("Access-Control-Allow-Origin", "*")
                .header("Cache-Control", cache_control)
                .body(Full::new(Bytes::from(bytes)))
                .unwrap();
        }
        return Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", mime)
            .header("Accept-Ranges", "bytes")
            .header("Access-Control-Allow-Origin", "*")
            .header("Cache-Control", cache_control)
            .body(Full::new(Bytes::from(bytes)))
            .unwrap();
    }
    text_resp(StatusCode::NOT_FOUND, "text/plain", "Not found")
}

/// Parse a single HTTP `Range: bytes=start-end` header against `total`
/// bytes, returning inclusive `(start, end)`. Supports `bytes=a-b`,
/// `bytes=a-` (to EOF), and suffix `bytes=-n`.
fn parse_byte_range(header: &str, total: usize) -> Option<(usize, usize)> {
    if total == 0 {
        return None;
    }
    let spec = header.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let suffix: usize = b.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: usize = a.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if b.trim().is_empty() {
        total - 1
    } else {
        b.trim().parse::<usize>().ok()?.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn ai_clients_status(root_dir: &Path) -> Value {
    let entry = |client: &str| {
        let path = ai_client_config_path(client, root_dir);
        let connected = path
            .as_deref()
            .map(config_has_fxckstudio)
            .unwrap_or(false);
        json!({
            "connected": connected,
            "config_path": path.as_deref().map(clean_path_string),
        })
    };
    json!({
        "claude": entry("claude"),
        "cursor": entry("cursor"),
        "muse": entry("muse"),
    })
}

fn run_system_probes() -> Value {
    let browser_path = fp_render::find_browser();
    let browser_name = browser_path
        .as_deref()
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .map(|s| match s.to_ascii_lowercase().as_str() {
            "chrome" => "Google Chrome".to_string(),
            "brave" => "Brave Browser".to_string(),
            "msedge" => "Microsoft Edge".to_string(),
            _ => s.to_string(),
        })
        .unwrap_or_else(|| "Not found".to_string());

    let ff_bin = resolve_tool_bin("ffmpeg");
    let ff_ok = std::process::Command::new(&ff_bin)
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    let nvenc = if ff_ok {
        std::process::Command::new(&ff_bin)
            .args(["-hide_banner", "-encoders"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("h264_nvenc"))
            .unwrap_or(false)
    } else {
        false
    };

    let gpu_name = std::process::Command::new("nvidia-smi")
        .args(["--query-gpu=name", "--format=csv,noheader"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty());

    json!({
        "browser": {
            "ok": browser_path.is_some(),
            "name": browser_name,
            "path": browser_path.as_deref().map(clean_path_string),
        },
        "ffmpeg": {
            "ok": ff_ok,
            "path": clean_path_string(&ff_bin),
            "nvenc": nvenc,
        },
        "gpu": {
            "ok": gpu_name.is_some(),
            "name": gpu_name.unwrap_or_else(|| "CPU fallback (libx264)".to_string()),
        },
    })
}

fn system_probes(force_refresh: bool) -> Value {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<Value>>> = std::sync::OnceLock::new();
    let lock = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if !force_refresh {
        if let Ok(guard) = lock.lock() {
            if let Some(ref val) = *guard {
                return val.clone();
            }
        }
    }
    let fresh = run_system_probes();
    if let Ok(mut guard) = lock.lock() {
        *guard = Some(fresh.clone());
    }
    fresh
}

fn install_portable_ffmpeg(root_dir: &Path) -> Result<String, String> {
    let ff_bin = resolve_tool_bin("ffmpeg");
    if std::process::Command::new(&ff_bin)
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return Ok(format!("FFmpeg is already available at {}", clean_path_string(&ff_bin)));
    }
    #[cfg(windows)]
    {
        let bin_dir = root_dir.join("bin");
        let _ = std::fs::create_dir_all(&bin_dir);
        let script = r#"
$ErrorActionPreference = 'Stop'
$binDir = $env:FXCK_BIN_DIR
$tmpZip = Join-Path $binDir 'ffmpeg-essentials.zip'
$tmpDir = Join-Path $binDir '_ff_extract'
Invoke-WebRequest -Uri 'https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip' -OutFile $tmpZip -UseBasicParsing
if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
Expand-Archive -Path $tmpZip -DestinationPath $tmpDir -Force
$ff = Get-ChildItem -Path $tmpDir -Recurse -Filter 'ffmpeg.exe' | Select-Object -First 1
$fp = Get-ChildItem -Path $tmpDir -Recurse -Filter 'ffprobe.exe' | Select-Object -First 1
if (-not $ff -or -not $fp) { throw 'Downloaded archive missing ffmpeg.exe / ffprobe.exe' }
Copy-Item $ff.FullName (Join-Path $binDir 'ffmpeg.exe') -Force
Copy-Item $fp.FullName (Join-Path $binDir 'ffprobe.exe') -Force
Remove-Item -Force $tmpZip -EA SilentlyContinue
Remove-Item -Recurse -Force $tmpDir -EA SilentlyContinue
Write-Output 'INSTALLED_PORTABLE_FFMPEG'
"#;
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("FXCK_BIN_DIR", &bin_dir)
            .output()
            .map_err(|e| format!("failed to launch PowerShell installer: {e}"))?;
        if out.status.success() && bin_dir.join("ffmpeg.exe").is_file() {
            return Ok(format!(
                "Installed portable FFmpeg + FFprobe into {}",
                clean_path_string(&bin_dir)
            ));
        }
        Err(format!(
            "FFmpeg download failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
    #[cfg(not(windows))]
    {
        let _ = root_dir;
        Err("Install ffmpeg via your package manager (brew/apt) and click Refresh.".to_string())
    }
}

fn build_preflight(root_dir: &Path, port: u16, studio_key: &str, force_refresh: bool) -> Value {
    let sys = system_probes(force_refresh);
    let qwen_ready = fp_render::voice::qwen3_available(root_dir);
    let ai_clients = ai_clients_status(root_dir);
    let all_core_ok = sys["browser"]["ok"].as_bool().unwrap_or(false)
        && sys["ffmpeg"]["ok"].as_bool().unwrap_or(false);
    json!({
        "ok": all_core_ok,
        "browser": sys["browser"],
        "ffmpeg": sys["ffmpeg"],
        "gpu": sys["gpu"],
        "voice": {
            "qwen3_ready": qwen_ready,
            "active_engine": if qwen_ready { "Qwen3-TTS 1.7B (Local GPU)" } else { "Windows SAPI (Built-in)" },
            "default_speaker": if qwen_ready { "Aiden" } else { "Default" },
        },
        "ai_clients": ai_clients,
        "studio_key": studio_key,
        "http_endpoint": format!("http://127.0.0.1:{port}/mcp"),
        "studio_url": format!("http://127.0.0.1:{port}/"),
    })
}

fn text_resp(status: StatusCode, mime: &str, body: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Access-Control-Allow-Origin", "*")
        .header("Cache-Control", "no-store")
        .body(Full::new(Bytes::from(body.as_bytes().to_vec())))
        .unwrap()
}

fn json_resp(status: StatusCode, val: &Value) -> Response<Full<Bytes>> {
    let s = serde_json::to_string(val).unwrap_or_else(|_| "{}".into());
    text_resp(status, "application/json; charset=utf-8", &s)
}

fn guess_mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "wasm" => "application/wasm",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "txt" => "text/plain; charset=utf-8",
        "srt" => "application/x-subrip; charset=utf-8",
        "vtt" => "text/vtt; charset=utf-8",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        if k == key {
            return Some(percent_decode_str(v).decode_utf8_lossy().into_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{parse_byte_range, query_param};

    #[test]
    fn byte_range_parsing_cases() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_byte_range("bytes=-100", 1000), Some((900, 999)));
        assert_eq!(parse_byte_range("bytes=0-5000", 1000), Some((0, 999)));
        assert_eq!(parse_byte_range("bytes=1000-", 1000), None);
        assert_eq!(parse_byte_range("bytes=50-10", 1000), None);
        assert_eq!(parse_byte_range("bytes=0-10", 0), None);
        assert_eq!(parse_byte_range("items=0-10", 100), None);
    }

    #[test]
    fn query_param_parses_encoded_values() {
        let q = "format=vtt&max_words=3&download=1&name=hello%20world";
        assert_eq!(query_param(q, "format").as_deref(), Some("vtt"));
        assert_eq!(query_param(q, "max_words").as_deref(), Some("3"));
        assert_eq!(query_param(q, "download").as_deref(), Some("1"));
        assert_eq!(query_param(q, "name").as_deref(), Some("hello world"));
        assert_eq!(query_param(q, "missing"), None);
        assert_eq!(query_param("", "format"), None);
    }
}
