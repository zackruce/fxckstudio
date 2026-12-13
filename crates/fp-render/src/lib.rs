use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use image::{DynamicImage, GenericImage, ImageFormat, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

pub mod audio;
pub mod voice;

#[derive(Debug, Error)]
pub enum RenderError {
    #[error("No Chromium-based browser (Chrome/Brave/Edge) found")]
    NoBrowser,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("WebSocket error: {0}")]
    Ws(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("CDP error: {0}")]
    Cdp(String),
    #[error("FFmpeg failed: {0}")]
    Ffmpeg(String),
}

pub type RenderResult<T> = Result<T, RenderError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameCapture {
    pub time_s: f64,
    pub width: u32,
    pub height: u32,
    pub mime: String,
    pub base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderReport {
    pub output_path: String,
    pub frames: u32,
    pub fps: u32,
    pub width: u32,
    pub height: u32,
    pub encoder: String,
    pub capture_format: String,
    pub elapsed_ms: u128,
    /// Worker tabs actually used for capture (1 = serial main tab,
    /// >1 = parallel multi-tab capture inside the warm Chromium).
    pub workers: usize,
}

/// Live render progress: `(frames_done, total_frames)` sent every ~10
/// frames and at 100% when the caller supplies a sender.
pub type RenderProgressSender = tokio::sync::mpsc::UnboundedSender<(u32, u32)>;

/// Normalize a requested worker-tab count: default 3, clamped to 1..=4.
pub fn normalize_workers(requested: Option<usize>) -> usize {
    requested.unwrap_or(3).clamp(1, 4)
}

/// Workers actually used for a render of `total_frames` frames:
/// parallel capture only kicks in above one worker and when there are
/// at least `workers * 2` frames to distribute.
pub fn effective_workers(requested: Option<usize>, total_frames: u32) -> usize {
    let w = normalize_workers(requested);
    if w > 1 && total_frames >= (w as u32) * 2 {
        w
    } else {
        1
    }
}

/// Normalize a requested capture format: `"jpeg"` (CDP JPEG q92 ->
/// FFmpeg mjpeg, fast drafts) or the lossless default `"png"`.
pub fn normalize_capture_format(requested: Option<&str>) -> &'static str {
    match requested {
        Some(f) if f.eq_ignore_ascii_case("jpeg") || f.eq_ignore_ascii_case("jpg") => "jpeg",
        _ => "png",
    }
}

/// Pure testable core of the `FP_FORCE_NVENC_FAIL=1` override: when the
/// encoder is `h264_nvenc` and the env value is `"1"`, the NVENC attempt
/// fails immediately so the `libx264` fallback path is exercised.
pub fn nvenc_forced_failure(encoder: &str, env_value: Option<&str>) -> bool {
    encoder == "h264_nvenc" && env_value == Some("1")
}

fn nvenc_forced_failure_from_env(encoder: &str) -> bool {
    nvenc_forced_failure(
        encoder,
        std::env::var("FP_FORCE_NVENC_FAIL").ok().as_deref(),
    )
}

/// Terminate a process *tree* rooted at `pid` (the process plus every
/// descendant), silently. On Windows this runs
/// `taskkill /PID <pid> /T /F`, which reaps headless Chrome's whole
/// subprocess tree and the `uv` venv launcher's
/// `Scripts\python.exe` -> `cpython-3.12\python.exe` grandchild that a
/// plain `child.start_kill()` would leave orphaned (holding GPU VRAM).
/// No-op for `pid == 0` or an already-exited pid. Synchronous by
/// design so `Drop` impls can call it too.
pub fn kill_process_tree(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Counter making every headless-Chrome temp profile unique per
/// session (`fxck-cdp-<pid>-<counter>`), so a warm-pool relaunch in
/// the same process never collides with a stale profile dir.
static PROFILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `loaded_rev` sentinel meaning "no page revision loaded yet": the
/// first capture at any real revision must reload the page.
pub const NEVER_LOADED_REV: u64 = u64::MAX;

/// Whether a capture at workspace revision `current_rev` must reload
/// the page because the warm tab still shows `loaded_rev` (or nothing).
pub fn rev_needs_reload(loaded_rev: u64, current_rev: u64) -> bool {
    loaded_rev != current_rev
}

/// CDP `Page.captureScreenshot` params for a capture format. PNG asks
/// Chrome for `optimizeForSpeed: true` — still 100% lossless PNG, but
/// with a significantly faster encode path; JPEG q92 is unchanged.
pub fn screenshot_params(capture_format: &str) -> Value {
    if capture_format == "jpeg" {
        json!({
            "format": "jpeg",
            "quality": 92,
            "fromSurface": true
        })
    } else {
        json!({
            "format": "png",
            "fromSurface": true,
            "optimizeForSpeed": true
        })
    }
}

/// CDP `clip` rectangle capturing the full viewport at `scale`
/// (< 1.0 downscales inside Chrome, so a preview thumbnail skips the
/// CPU PNG decode + resize + re-encode round-trip entirely).
pub fn screenshot_clip_params(clip_w: u32, clip_h: u32, scale: f64) -> Value {
    json!({
        "x": 0,
        "y": 0,
        "width": clip_w,
        "height": clip_h,
        "scale": scale
    })
}

/// Whether a failed first encode pass should retry with `libx264`.
///
/// Only a genuine FFmpeg/encoder failure ([`RenderError::Ffmpeg`]) on
/// the `h264_nvenc` attempt qualifies: a CDP worker failure
/// ([`RenderError::Cdp`]) means Chromium misbehaved, and re-rendering
/// the same broken capture through a CPU encoder would only mask the
/// real cause behind a slower second failure.
pub fn should_fallback_to_x264(encoder: &str, err: &RenderError) -> bool {
    encoder == "h264_nvenc" && matches!(err, RenderError::Ffmpeg(_))
}

/// Layout of a stitched contact-sheet grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetDimensions {
    pub sheet_w: u32,
    pub sheet_h: u32,
    pub cell_w: u32,
    pub cell_h: u32,
    pub cols: u32,
    pub rows: u32,
    pub pad: u32,
}

/// Compute contact-sheet dimensions for `count` tiles in `cols` columns.
pub fn contact_sheet_dimensions(
    cols: u32,
    count: usize,
    cell_width: u32,
    viewport_w: u32,
    viewport_h: u32,
) -> SheetDimensions {
    let cols = cols.max(1);
    let cell_w = cell_width.max(1);
    let count_u = (count.max(1)) as u32;
    let rows = ((count_u + cols - 1) / cols).max(1);
    let cell_h = ((viewport_h as f64) * (cell_w as f64 / viewport_w.max(1) as f64))
        .round()
        .max(1.0) as u32;
    let pad = 8u32;
    SheetDimensions {
        sheet_w: cols * cell_w + (cols + 1) * pad,
        sheet_h: rows * cell_h + (rows + 1) * pad,
        cell_w,
        cell_h,
        cols,
        rows,
        pad,
    }
}

/// Format a timestamp for a contact-sheet tile label, e.g. `01.50s`.
pub fn format_timestamp_label(time_s: f64) -> String {
    format!("{:05.2}s", time_s.max(0.0))
}

const LABEL_SCALE: u32 = 2;
const LABEL_PAD_X: u32 = 6;
const LABEL_PAD_Y: u32 = 4;

/// Tiny built-in 5x7 bitmap glyphs (one byte per row, MSB = leftmost pixel).
fn glyph_for(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x0E, 0x11, 0x01, 0x06, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        's' | 'S' => [0x0F, 0x10, 0x0E, 0x01, 0x01, 0x11, 0x0E],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
    }
}

/// Pixel size (width, height) of the dark pill drawn behind `text`.
pub fn timestamp_label_size(text: &str) -> (u32, u32) {
    let n = (text.chars().count().max(1)) as u32;
    let advance = 5 * LABEL_SCALE + 2;
    let text_w = n * advance - 2;
    (text_w + 2 * LABEL_PAD_X, 7 * LABEL_SCALE + 2 * LABEL_PAD_Y)
}

/// Whether pill-local `(lx, ly)` is inside the rounded pill shape.
fn pill_contains(lx: i32, ly: i32, pw: i32, ph: i32, radius: i32) -> bool {
    if lx < 0 || ly < 0 || lx >= pw || ly >= ph {
        return false;
    }
    let corner = if lx < radius && ly < radius {
        Some((radius - 1 - lx, radius - 1 - ly))
    } else if lx >= pw - radius && ly < radius {
        Some((lx - (pw - radius), radius - 1 - ly))
    } else if lx < radius && ly >= ph - radius {
        Some((radius - 1 - lx, ly - (ph - radius)))
    } else if lx >= pw - radius && ly >= ph - radius {
        Some((lx - (pw - radius), ly - (ph - radius)))
    } else {
        None
    };
    match corner {
        Some((dx, dy)) => dx * dx + dy * dy <= radius * radius,
        None => true,
    }
}

/// Draw a crisp dark rounded pill with white bitmap text at `(x0, y0)`,
/// ringed by a 1px slate border so the pill stays separated from
/// near-black video frames. Returns the pill size actually used.
pub fn draw_text_label(img: &mut RgbaImage, x0: u32, y0: u32, text: &str) -> (u32, u32) {
    let (pill_w, pill_h) = timestamp_label_size(text);
    let img_w = img.width();
    let img_h = img.height();
    let radius: i32 = 6;
    let dark = Rgba([13, 15, 20, 255]);
    let border = Rgba([62, 72, 92, 255]);
    let pw = pill_w as i32;
    let ph = pill_h as i32;
    for py in y0..y0.saturating_add(pill_h) {
        if py >= img_h {
            break;
        }
        for px in x0..x0.saturating_add(pill_w) {
            if px >= img_w {
                break;
            }
            let lx = (px - x0) as i32;
            let ly = (py - y0) as i32;
            if !pill_contains(lx, ly, pw, ph, radius) {
                continue;
            }
            // 1px outline: any inside pixel with an outside 4-neighbour
            // follows the rounded shape exactly.
            let is_border = !pill_contains(lx - 1, ly, pw, ph, radius)
                || !pill_contains(lx + 1, ly, pw, ph, radius)
                || !pill_contains(lx, ly - 1, pw, ph, radius)
                || !pill_contains(lx, ly + 1, pw, ph, radius);
            img.put_pixel(px, py, if is_border { border } else { dark });
        }
    }

    let white = Rgba([245, 248, 255, 255]);
    let advance = 5 * LABEL_SCALE + 2;
    for (ci, ch) in text.chars().enumerate() {
        let glyph = glyph_for(ch);
        let gx0 = x0 + LABEL_PAD_X + (ci as u32) * advance;
        let gy0 = y0 + LABEL_PAD_Y;
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if bits & (0x10 >> col) == 0 {
                    continue;
                }
                for sy in 0..LABEL_SCALE {
                    for sx in 0..LABEL_SCALE {
                        let px = gx0 + col * LABEL_SCALE + sx;
                        let py = gy0 + (row as u32) * LABEL_SCALE + sy;
                        if px < img_w && py < img_h {
                            img.put_pixel(px, py, white);
                        }
                    }
                }
            }
        }
    }
    (pill_w, pill_h)
}

/// Draw the timestamp pill (e.g. `01.50s`) at a tile's top-left corner.
pub fn draw_timestamp_label(img: &mut RgbaImage, x0: u32, y0: u32, time_s: f64) -> (u32, u32) {
    draw_text_label(img, x0, y0, &format_timestamp_label(time_s))
}

pub fn find_browser() -> Option<PathBuf> {
    if let Ok(custom) = std::env::var("FP_BROWSER_PATH") {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

type CdpWs = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

/// Send one CDP JSON-RPC command over `ws` and await the matching response `id`.
async fn cdp_rpc_timeout(
    ws: &mut CdpWs,
    id: u64,
    session_id: Option<&str>,
    method: &str,
    params: Value,
    timeout: Duration,
) -> RenderResult<Value> {
    let mut payload = json!({
        "id": id,
        "method": method,
        "params": params,
    });
    if let Some(sid) = session_id {
        payload["sessionId"] = json!(sid);
    }
    ws.send(Message::Text(payload.to_string().into())).await?;

    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let msg = tokio::time::timeout_at(deadline, ws.next())
            .await
            .map_err(|_| RenderError::Cdp(format!("CDP timeout waiting for {method}")))?
            .ok_or_else(|| RenderError::Cdp("CDP socket closed".into()))??;

        if let Message::Text(txt) = msg {
            let v: Value = serde_json::from_str(&txt)?;
            if v.get("id").and_then(|x| x.as_u64()) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(RenderError::Cdp(err.to_string()));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

async fn cdp_rpc(
    ws: &mut CdpWs,
    id: u64,
    session_id: Option<&str>,
    method: &str,
    params: Value,
) -> RenderResult<Value> {
    cdp_rpc_timeout(ws, id, session_id, method, params, Duration::from_secs(20)).await
}

struct BrowserSession {
    child: Child,
    ws: CdpWs,
    session_id: String,
    current_url: String,
    viewport_w: u32,
    viewport_h: u32,
    next_id: AtomicU64,
    /// Remote-debugging port parsed from the browser DevTools WS URL.
    debug_port: u16,
    /// Main warm page target (kept alive for fast preview seeks).
    main_target_id: String,
    /// Per-session `--user-data-dir` under `%TEMP%`
    /// (`fxck-cdp-<pid>-<counter>`); deleted on shutdown/Drop so no
    /// temp profile ever leaks.
    temp_profile: PathBuf,
    /// Workspace revision the main tab's page was loaded at
    /// ([`NEVER_LOADED_REV`] until the first revision-aware capture).
    loaded_rev: u64,
}

/// Extract the TCP port from a `ws://127.0.0.1:<port>/...` URL.
fn parse_debug_port(ws_url: &str) -> u16 {
    let after_scheme = ws_url.split("://").nth(1).unwrap_or(ws_url);
    after_scheme
        .split(':')
        .nth(1)
        .and_then(|s| s.split('/').next())
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0)
}

/// Look up a target's direct page WebSocket URL via the DevTools HTTP
/// `/json/list` endpoint (fallback when the constructed
/// `/devtools/page/<targetId>` URL does not connect).
async fn fetch_page_ws_url(debug_port: u16, target_id: &str) -> Option<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", debug_port))
        .await
        .ok()?;
    stream
        .write_all(b"GET /json/list HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .await
        .ok()?;
    let mut raw: Vec<u8> = Vec::new();
    stream.read_to_end(&mut raw).await.ok()?;
    let text = String::from_utf8_lossy(&raw);
    let header_end = text.find("\r\n\r\n")?;
    let body = &text[header_end + 4..];
    let v: Value = serde_json::from_str(body).ok()?;
    v.as_array()?.iter().find_map(|entry| {
        if entry.get("id").and_then(|x| x.as_str()) == Some(target_id) {
            entry
                .get("webSocketDebuggerUrl")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
        } else {
            None
        }
    })
}

impl Drop for BrowserSession {
    fn drop(&mut self) {
        // Backup cleanup for every path that bypasses the explicit
        // `CdpPool::shutdown` (dead-session recovery, pool drop):
        // kill the whole Chrome tree, then best-effort remove the
        // temp profile so zero `fxck-cdp-*` dirs are left behind.
        if let Some(pid) = self.child.id() {
            kill_process_tree(pid);
        }
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.temp_profile);
    }
}

impl BrowserSession {
    async fn launch() -> RenderResult<Self> {
        let browser = find_browser().ok_or(RenderError::NoBrowser)?;
        let temp_profile = std::env::temp_dir().join(format!(
            "fxck-cdp-{}-{}",
            std::process::id(),
            PROFILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&temp_profile);

        let mut cmd = Command::new(&browser);
        cmd.args([
            "--headless=new",
            "--remote-debugging-port=0",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-extensions",
            "--disable-sync",
            "--disable-default-apps",
            "--disable-component-update",
            "--no-pings",
            "--disable-background-timer-throttling",
            "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows",
            "--mute-audio",
            "--hide-scrollbars",
            &format!("--user-data-dir={}", temp_profile.display()),
            "about:blank",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

        let mut child = cmd.spawn()?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| RenderError::Cdp("Failed to capture browser stderr".into()))?;
        let mut reader = BufReader::new(stderr).lines();

        let ws_url = tokio::time::timeout(Duration::from_secs(12), async {
            while let Ok(Some(line)) = reader.next_line().await {
                if let Some(pos) = line.find("ws://") {
                    return Some(line[pos..].trim().to_string());
                }
            }
            None
        })
        .await
        .ok()
        .flatten()
        .ok_or_else(|| RenderError::Cdp("Timed out waiting for DevTools WebSocket URL".into()))?;

        // Keep draining stderr in background so browser doesn't block on pipe
        tokio::spawn(async move {
            while let Ok(Some(_)) = reader.next_line().await {}
        });

        let (ws, _) = tokio_tungstenite::connect_async(&ws_url).await?;

        let debug_port = parse_debug_port(&ws_url);
        let mut sess = Self {
            child,
            ws,
            session_id: String::new(),
            current_url: String::new(),
            viewport_w: 0,
            viewport_h: 0,
            next_id: AtomicU64::new(1),
            debug_port,
            main_target_id: String::new(),
            temp_profile,
            loaded_rev: NEVER_LOADED_REV,
        };

        let created = sess
            .send_browser("Target.createTarget", json!({ "url": "about:blank" }))
            .await?;
        let target_id = created["targetId"]
            .as_str()
            .ok_or_else(|| RenderError::Cdp("Missing targetId".into()))?
            .to_string();
        sess.main_target_id = target_id.clone();

        let attached = sess
            .send_browser(
                "Target.attachToTarget",
                json!({ "targetId": target_id, "flatten": true }),
            )
            .await?;
        sess.session_id = attached["sessionId"]
            .as_str()
            .ok_or_else(|| RenderError::Cdp("Missing sessionId".into()))?
            .to_string();

        sess.send_page("Page.enable", json!({})).await?;
        sess.send_page("Runtime.enable", json!({})).await?;
        Ok(sess)
    }

    async fn send_raw(
        &mut self,
        session_id: Option<&str>,
        method: &str,
        params: Value,
    ) -> RenderResult<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        cdp_rpc(&mut self.ws, id, session_id, method, params).await
    }

    async fn send_browser(&mut self, method: &str, params: Value) -> RenderResult<Value> {
        self.send_raw(None, method, params).await
    }

    async fn send_page(&mut self, method: &str, params: Value) -> RenderResult<Value> {
        let sid = self.session_id.clone();
        self.send_raw(Some(&sid), method, params).await
    }

    /// Open a fresh browser context. In headless Chrome a context
    /// gets its own window, so a worker tab inside it stays the
    /// active/visible tab of that window — unlike extra tabs in the
    /// main window, which Chrome backgrounds (no RAF, and
    /// `Page.captureScreenshot` eventually stalls waiting for a
    /// surface that never composites).
    async fn create_browser_context(&mut self) -> RenderResult<String> {
        let created = self
            .send_browser("Target.createBrowserContext", json!({}))
            .await?;
        created["browserContextId"]
            .as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| RenderError::Cdp("Missing browserContextId".into()))
    }

    /// Open a page target inside a specific browser context/window.
    async fn create_target_in_context(
        &mut self,
        browser_context_id: &str,
    ) -> RenderResult<String> {
        let created = self
            .send_browser(
                "Target.createTarget",
                json!({ "url": "about:blank", "browserContextId": browser_context_id }),
            )
            .await?;
        created["targetId"]
            .as_str()
            .map(|s| s.to_string())
            .ok_or_else(|| RenderError::Cdp("Missing targetId for worker tab".into()))
    }

    /// Dispose a worker browser context (and any targets left in it).
    async fn dispose_browser_context(&mut self, browser_context_id: &str) {
        let _ = self
            .send_browser(
                "Target.disposeBrowserContext",
                json!({ "browserContextId": browser_context_id }),
            )
            .await;
    }

    /// Close a helper worker target, leaving the main warm tab alive.
    async fn close_target(&mut self, target_id: &str) {
        if target_id.is_empty() || target_id == self.main_target_id {
            return;
        }
        let _ = self
            .send_browser("Target.closeTarget", json!({ "targetId": target_id }))
            .await;
    }

    async fn ensure_loaded(&mut self, url: &str, width: u32, height: u32, force_reload: bool) -> RenderResult<()> {
        if self.viewport_w != width || self.viewport_h != height {
            self.send_page(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": width,
                    "height": height,
                    "deviceScaleFactor": 1,
                    "mobile": false
                }),
            )
            .await?;
            self.viewport_w = width;
            self.viewport_h = height;
        }

        if self.current_url != url || force_reload {
            self.send_page("Page.navigate", json!({ "url": url })).await?;
            self.current_url = url.to_string();
            // Wait until document ready + canvas initialized
            for _ in 0..40 {
                let res = self
                    .eval_js("document.readyState === 'complete'")
                    .await
                    .unwrap_or(Value::Bool(false));
                if res.as_bool() == Some(true) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        Ok(())
    }

    async fn eval_js_timeout(&mut self, expr: &str, timeout: Duration) -> RenderResult<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let sid = self.session_id.clone();
        let res = cdp_rpc_timeout(
            &mut self.ws,
            id,
            Some(&sid),
            "Runtime.evaluate",
            json!({
                "expression": expr,
                "awaitPromise": true,
                "returnByValue": true
            }),
            timeout,
        )
        .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            return Err(RenderError::Cdp(format!("JS exception: {exc}")));
        }
        Ok(res["result"]["value"].clone())
    }

    async fn eval_js(&mut self, expr: &str) -> RenderResult<Value> {
        self.eval_js_timeout(expr, Duration::from_secs(20)).await
    }

    async fn seek_to(&mut self, time_s: f64) -> RenderResult<()> {
        let script = format!(
            r#"(async () => {{
                if (typeof window.__fpSeek === 'function') {{
                    window.__fpSeek({time_s});
                    await new Promise(r => requestAnimationFrame(r));
                }} else {{
                    window.postMessage({{ source: 'hf-parent', type: 'control', action: 'pause' }}, '*');
                    window.postMessage({{ source: 'hf-parent', type: 'control', action: 'seek', time: {time_s} }}, '*');
                    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
                }}
                return true;
            }})()"#
        );
        let _ = self.eval_js(&script).await?;
        Ok(())
    }

    /// Fast deterministic seek for render loops. When the page exposes
    /// `window.__fpSeek` it draws the exact frame synchronously, so a
    /// single `requestAnimationFrame` lets the canvas commit — half the
    /// vsync waits of the double-RAF preview seek, with identical
    /// output. Pages without `__fpSeek` (`hf-parent` postMessage
    /// projects) keep the safe double-RAF fallback.
    async fn seek_for_render(&mut self, time_s: f64) -> RenderResult<()> {
        let script = format!(
            r#"(async () => {{
                if (typeof window.__fpSeek === 'function') {{
                    window.__fpSeek({time_s});
                    await new Promise(r => requestAnimationFrame(r));
                }} else {{
                    window.postMessage({{ source: 'hf-parent', type: 'control', action: 'pause' }}, '*');
                    window.postMessage({{ source: 'hf-parent', type: 'control', action: 'seek', time: {time_s} }}, '*');
                    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
                }}
                return true;
            }})()"#
        );
        let _ = self.eval_js(&script).await?;
        Ok(())
    }

    async fn screenshot(&mut self, capture_format: &str) -> RenderResult<Vec<u8>> {
        let params = screenshot_params(capture_format);
        let res = self.send_page("Page.captureScreenshot", params).await?;
        let b64 = res["data"]
            .as_str()
            .ok_or_else(|| RenderError::Cdp("Missing screenshot data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| RenderError::Cdp(e.to_string()))
    }

    async fn screenshot_png(&mut self) -> RenderResult<Vec<u8>> {
        self.screenshot("png").await
    }

    /// Full-viewport screenshot downscaled by Chrome itself via the
    /// CDP `clip.scale` parameter (preview thumbnails only).
    async fn screenshot_scaled(
        &mut self,
        clip_w: u32,
        clip_h: u32,
        scale: f64,
    ) -> RenderResult<Vec<u8>> {
        let mut params = screenshot_params("png");
        params["clip"] = screenshot_clip_params(clip_w, clip_h, scale);
        let res = self.send_page("Page.captureScreenshot", params).await?;
        let b64 = res["data"]
            .as_str()
            .ok_or_else(|| RenderError::Cdp("Missing screenshot data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| RenderError::Cdp(e.to_string()))
    }
}

/// One parallel-render worker tab: owns its own direct page WebSocket
/// (`/devtools/page/<targetId>`) to the single warm Chromium process,
/// so worker tasks never contend on the browser-level socket.
struct TargetSession {
    ws: CdpWs,
    next_id: u64,
}

impl TargetSession {
    async fn connect(debug_port: u16, target_id: &str) -> RenderResult<Self> {
        let constructed = format!("ws://127.0.0.1:{debug_port}/devtools/page/{target_id}");
        match tokio_tungstenite::connect_async(&constructed).await {
            Ok((ws, _)) => Ok(Self { ws, next_id: 1 }),
            Err(first) => {
                // Fall back to the URL Chrome itself advertises in
                // GET /json/list for this target.
                let Some(listed) = fetch_page_ws_url(debug_port, target_id).await else {
                    return Err(RenderError::Cdp(format!(
                        "worker tab connect failed ({first}); no /json/list entry for {target_id}"
                    )));
                };
                let (ws, _) = tokio_tungstenite::connect_async(&listed).await?;
                Ok(Self { ws, next_id: 1 })
            }
        }
    }

    async fn call_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> RenderResult<Value> {
        self.next_id += 1;
        cdp_rpc_timeout(&mut self.ws, self.next_id, None, method, params, timeout).await
    }

    async fn call(&mut self, method: &str, params: Value) -> RenderResult<Value> {
        self.call_timeout(method, params, Duration::from_secs(20))
            .await
    }

    async fn eval_js_timeout(&mut self, expr: &str, timeout: Duration) -> RenderResult<Value> {
        let res = self
            .call_timeout(
                "Runtime.evaluate",
                json!({
                    "expression": expr,
                    "awaitPromise": true,
                    "returnByValue": true
                }),
                timeout,
            )
            .await?;
        if let Some(exc) = res.get("exceptionDetails") {
            return Err(RenderError::Cdp(format!("JS exception: {exc}")));
        }
        Ok(res["result"]["value"].clone())
    }

    async fn eval_js(&mut self, expr: &str) -> RenderResult<Value> {
        self.eval_js_timeout(expr, Duration::from_secs(20)).await
    }

    async fn seek_for_render(&mut self, time_s: f64) -> RenderResult<()> {
        // Worker tabs run in the background, where Chrome may never
        // fire requestAnimationFrame (a plain RAF await would hang
        // until the CDP timeout). `__fpSeek` draws synchronously, and
        // the following Page.captureScreenshot forces a surface
        // frame, so race each RAF against a short timer: active tabs
        // resolve on the RAF as before, background tabs resolve on
        // the timer and still capture the synchronously drawn frame.
        let script = format!(
            r#"(async () => {{
                const tick = () => new Promise(r => {{
                    let done = false;
                    const fin = () => {{ if (!done) {{ done = true; r(); }} }};
                    requestAnimationFrame(() => fin());
                    setTimeout(fin, 20);
                }});
                if (typeof window.__fpSeek === 'function') {{
                    window.__fpSeek({time_s});
                    await tick();
                }} else {{
                    window.postMessage({{ source: 'hf-parent', type: 'control', action: 'pause' }}, '*');
                    window.postMessage({{ source: 'hf-parent', type: 'control', action: 'seek', time: {time_s} }}, '*');
                    await tick();
                    await tick();
                }}
                return true;
            }})()"#
        );
        let _ = self.eval_js(&script).await?;
        Ok(())
    }

    async fn screenshot(&mut self, capture_format: &str) -> RenderResult<Vec<u8>> {
        let params = screenshot_params(capture_format);
        let res = self.call("Page.captureScreenshot", params).await?;
        let b64 = res["data"]
            .as_str()
            .ok_or_else(|| RenderError::Cdp("Missing screenshot data".into()))?;
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| RenderError::Cdp(e.to_string()))
    }

    async fn ensure_loaded(&mut self, url: &str, width: u32, height: u32) -> RenderResult<()> {
        self.call("Page.enable", json!({})).await?;
        self.call("Runtime.enable", json!({})).await?;
        let _ = self.call("Page.bringToFront", json!({})).await;
        self.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": 1,
                "mobile": false
            }),
        )
        .await?;
        self.call("Page.navigate", json!({ "url": url })).await?;
        // Tight 15ms readyState poll (100 tries = 1.5s ceiling) followed by
        // font readiness + optional `window.__fpReady` (or 80ms fallback for
        // async local fetches like manifest.json / plate images).
        for _ in 0..100 {
            let res = self
                .eval_js("document.readyState === 'complete'")
                .await
                .unwrap_or(Value::Bool(false));
            if res.as_bool() == Some(true) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let _ = self
            .eval_js(
                r#"(async () => {
                    if (document.fonts && document.fonts.ready) {
                        try { await Promise.race([document.fonts.ready, new Promise(r => setTimeout(r, 800))]); } catch {}
                    }
                    if (window.__fpReady && typeof window.__fpReady.then === 'function') {
                        await Promise.race([window.__fpReady, new Promise(r => setTimeout(r, 2000))]);
                    } else {
                        await new Promise(r => setTimeout(r, 80));
                    }
                    return true;
                })()"#,
            )
            .await;
        Ok(())
    }
}

pub struct CdpPool {
    session: Mutex<Option<BrowserSession>>,
}

impl Default for CdpPool {
    fn default() -> Self {
        Self {
            session: Mutex::new(None),
        }
    }
}

impl CdpPool {
    pub fn new() -> Self {
        Self::default()
    }

    async fn with_session<'a>(
        guard: &'a mut Option<BrowserSession>,
    ) -> RenderResult<&'a mut BrowserSession> {
        // Warm-Chromium auto-recovery: if the cached Chrome child has
        // already exited (crashed or killed between MCP calls), drop
        // the dead session and launch a fresh one so a long-running
        // MCP server self-heals instead of failing every capture.
        let child_exited = matches!(
            guard.as_mut().map(|sess| sess.child.try_wait()),
            Some(Ok(Some(_)))
        );
        if child_exited {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(BrowserSession::launch().await?);
        }
        Ok(guard.as_mut().unwrap())
    }

    pub async fn capture_frame(
        &self,
        url: &str,
        time_s: f64,
        viewport_w: u32,
        viewport_h: u32,
        out_width: Option<u32>,
        force_reload: bool,
    ) -> RenderResult<FrameCapture> {
        self.capture_frame_inner(url, time_s, viewport_w, viewport_h, out_width, force_reload, None)
            .await
    }

    /// Revision-aware capture for `preview_seek`: reloads the page
    /// only when `rev` differs from the revision the warm tab already
    /// shows, so consecutive seeks on an unchanged scene skip the
    /// HTML/JS reload entirely and return in milliseconds.
    pub async fn capture_frame_rev(
        &self,
        url: &str,
        time_s: f64,
        viewport_w: u32,
        viewport_h: u32,
        out_width: Option<u32>,
        rev: u64,
    ) -> RenderResult<FrameCapture> {
        self.capture_frame_inner(url, time_s, viewport_w, viewport_h, out_width, false, Some(rev))
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn capture_frame_inner(
        &self,
        url: &str,
        time_s: f64,
        viewport_w: u32,
        viewport_h: u32,
        out_width: Option<u32>,
        force_reload: bool,
        rev: Option<u64>,
    ) -> RenderResult<FrameCapture> {
        let mut guard = self.session.lock().await;
        let sess = Self::with_session(&mut guard).await?;
        let force = force_reload
            || rev.is_some_and(|r| rev_needs_reload(sess.loaded_rev, r));
        sess.ensure_loaded(url, viewport_w, viewport_h, force)
            .await?;
        if let Some(r) = rev {
            sess.loaded_rev = r;
        }
        sess.seek_to(time_s).await?;
        // Preview thumbnails downscale inside Chrome (CDP clip.scale)
        // instead of a CPU decode+resize+re-encode; if Chrome ever
        // ignores the scale, the dimension check below falls back to
        // the exact CPU resize path.
        let downscale = out_width.filter(|&tw| tw > 0 && tw < viewport_w);
        let png_bytes = match downscale {
            Some(target_w) => {
                sess.screenshot_scaled(
                    viewport_w,
                    viewport_h,
                    target_w as f64 / viewport_w.max(1) as f64,
                )
                .await?
            }
            None => sess.screenshot_png().await?,
        };

        let (final_bytes, w, h) = if let Some(target_w) = downscale {
            let expected_h = ((viewport_h as f64) * (target_w as f64 / viewport_w.max(1) as f64))
                .round()
                .max(1.0) as u32;
            // PNG IHDR width/height are big-endian at offsets 16/20.
            let png_dims = if png_bytes.len() >= 24 && png_bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
                let dw = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
                let dh = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
                Some((dw, dh))
            } else {
                None
            };
            if png_dims == Some((target_w, expected_h)) {
                (png_bytes, target_w, expected_h)
            } else {
                let img = image::load_from_memory(&png_bytes)?;
                let target_h = ((img.height() as f64) * (target_w as f64 / img.width().max(1) as f64))
                    .round()
                    .max(1.0) as u32;
                let resized = img.resize_exact(
                    target_w,
                    target_h,
                    image::imageops::FilterType::Triangle,
                );
                let mut buf = Cursor::new(Vec::new());
                resized.write_to(&mut buf, ImageFormat::Png)?;
                (buf.into_inner(), target_w, target_h)
            }
        } else {
            (png_bytes, viewport_w, viewport_h)
        };

        let b64 = base64::engine::general_purpose::STANDARD.encode(&final_bytes);
        Ok(FrameCapture {
            time_s,
            width: w,
            height: h,
            mime: "image/png".to_string(),
            base64: b64,
        })
    }

    /// Explicit graceful shutdown: brief CDP `Browser.close`
    /// (<= 800ms), then kill the whole Chrome process tree and reap
    /// it (<= 2s), then delete the temp profile with retries so
    /// Windows file locks release and **0 temp dirs remain**. Called
    /// by every `fxckstudio` command before exit; the Job Object is
    /// the hard-kill backstop and `Drop` the last-resort cleanup.
    /// Idempotent and safe on a never-launched pool.
    pub async fn shutdown(&self) {
        let mut guard = self.session.lock().await;
        let Some(mut sess) = guard.take() else {
            return;
        };
        let _ = tokio::time::timeout(
            Duration::from_millis(800),
            sess.send_browser("Browser.close", json!({})),
        )
        .await;
        if let Some(pid) = sess.child.id() {
            kill_process_tree(pid);
        }
        let _ = sess.child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), sess.child.wait()).await;
        let profile = sess.temp_profile.clone();
        drop(sess);
        drop(guard);
        for attempt in 0..4 {
            if !profile.exists() {
                break;
            }
            if std::fs::remove_dir_all(&profile).is_ok() {
                break;
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        }
    }

    pub async fn inspect_scene(
        &self,
        url: &str,
        time_s: f64,
        viewport_w: u32,
        viewport_h: u32,
    ) -> RenderResult<Value> {
        let mut guard = self.session.lock().await;
        let sess = Self::with_session(&mut guard).await?;
        sess.ensure_loaded(url, viewport_w, viewport_h, true)
            .await?;
        sess.seek_to(time_s).await?;
        let script = format!(
            r#"(() => {{
                if (typeof window.__fpInspect === 'function') {{
                    return window.__fpInspect({time_s});
                }}
                return {{
                    time_s: {time_s},
                    title: document.title,
                    width: window.innerWidth,
                    height: window.innerHeight,
                    note: 'Project page did not expose window.__fpInspect; standard DOM metadata returned'
                }};
            }})()"#
        );
        sess.eval_js(&script).await
    }

    pub async fn capture_contact_sheet(
        &self,
        url: &str,
        timestamps: &[f64],
        cols: u32,
        cell_width: u32,
        viewport_w: u32,
        viewport_h: u32,
    ) -> RenderResult<FrameCapture> {
        self.capture_contact_sheet_inner(url, timestamps, cols, cell_width, viewport_w, viewport_h, true, None)
            .await
    }

    /// Revision-aware contact sheet: reuses the warm tab when `rev`
    /// matches and asks Chrome to downscale each tile directly via CDP
    /// `clip.scale` (up to 16x fewer pixels encoded/transferred/decoded).
    #[allow(clippy::too_many_arguments)]
    pub async fn capture_contact_sheet_rev(
        &self,
        url: &str,
        timestamps: &[f64],
        cols: u32,
        cell_width: u32,
        viewport_w: u32,
        viewport_h: u32,
        rev: u64,
    ) -> RenderResult<FrameCapture> {
        self.capture_contact_sheet_inner(url, timestamps, cols, cell_width, viewport_w, viewport_h, false, Some(rev))
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn capture_contact_sheet_inner(
        &self,
        url: &str,
        timestamps: &[f64],
        cols: u32,
        cell_width: u32,
        viewport_w: u32,
        viewport_h: u32,
        force_reload: bool,
        rev: Option<u64>,
    ) -> RenderResult<FrameCapture> {
        let mut guard = self.session.lock().await;
        let sess = Self::with_session(&mut guard).await?;
        let force = force_reload
            || rev.is_some_and(|r| rev_needs_reload(sess.loaded_rev, r));
        sess.ensure_loaded(url, viewport_w, viewport_h, force)
            .await?;
        if let Some(r) = rev {
            sess.loaded_rev = r;
        }

        let dims = contact_sheet_dimensions(
            cols,
            timestamps.len(),
            cell_width,
            viewport_w,
            viewport_h,
        );
        let cols = dims.cols;
        let cell_w = dims.cell_w;
        let cell_h = dims.cell_h;
        let pad = dims.pad;
        let sheet_w = dims.sheet_w;
        let sheet_h = dims.sheet_h;
        let mut canvas = RgbaImage::from_pixel(sheet_w, sheet_h, Rgba([14, 16, 20, 255]));
        let scale = cell_w as f64 / viewport_w.max(1) as f64;
        let use_scaled = cell_w < viewport_w;

        for (idx, &ts) in timestamps.iter().enumerate() {
            sess.seek_to(ts).await?;
            let png = if use_scaled {
                sess.screenshot_scaled(viewport_w, viewport_h, scale).await?
            } else {
                sess.screenshot_png().await?
            };
            let img = image::load_from_memory(&png)?;
            let thumb = if img.width() == cell_w && img.height() == cell_h {
                img.to_rgba8()
            } else {
                img.resize_exact(cell_w, cell_h, image::imageops::FilterType::Triangle)
                    .to_rgba8()
            };

            let col = (idx as u32) % cols;
            let row = (idx as u32) / cols;
            let x0 = pad + col * (cell_w + pad);
            let y0 = pad + row * (cell_h + pad);
            let _ = canvas.copy_from(&thumb, x0, y0);
            // Timestamp pill (e.g. "01.50s") on the tile's top-left corner so
            // multimodal auditors know exactly which frame each tile shows.
            draw_timestamp_label(&mut canvas, x0, y0, ts);
        }

        let dyn_img = DynamicImage::ImageRgba8(canvas);
        let mut buf = Cursor::new(Vec::new());
        dyn_img.write_to(&mut buf, ImageFormat::Png)?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(buf.into_inner());
        Ok(FrameCapture {
            time_s: timestamps.first().copied().unwrap_or(0.0),
            width: sheet_w,
            height: sheet_h,
            mime: "image/png".to_string(),
            base64: b64,
        })
    }

    /// Render the project page to MP4 by streaming CDP frames to FFmpeg
    /// through a bounded pipelined writer (frame N+1 is captured while
    /// FFmpeg encodes frame N).
    ///
    /// If `h264_nvenc` fails to start or exits non-zero (e.g. no GPU), the
    /// render automatically retries with `libx264`; the encoder actually
    /// used is recorded in [`RenderReport::encoder`].
    /// When `audio_file` points at an existing file it is muxed in as AAC
    /// (`-c:a aac -b:a 192k -shortest`) so the Short carries synced audio.
    /// `capture_format` is `"png"` (lossless default) or `"jpeg"`
    /// (CDP JPEG q92 -> FFmpeg `mjpeg`, much faster draft previews).
    /// `workers` (default 3, clamped 1..=4) opens that many page tabs
    /// inside the single warm Chromium and captures frames round-robin
    /// across them in parallel when there are enough frames; captured
    /// bytes are reassembled strictly in frame order before encoding.
    /// `progress`, when supplied, receives `(done, total)` every ~10
    /// frames and at 100%.
    #[allow(clippy::too_many_arguments)]
    pub async fn render_video(
        &self,
        url: &str,
        width: u32,
        height: u32,
        fps: u32,
        duration_s: f64,
        out_path: &Path,
        preferred_encoder: Option<&str>,
        audio_file: Option<&Path>,
        capture_format: Option<&str>,
        workers: Option<usize>,
        progress: Option<RenderProgressSender>,
    ) -> RenderResult<RenderReport> {
        let start = std::time::Instant::now();
        let encoder = preferred_encoder.unwrap_or("h264_nvenc");
        let capture_format = normalize_capture_format(capture_format);
        let audio = audio_file.filter(|p| p.is_file());

        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut guard = self.session.lock().await;
        let sess = Self::with_session(&mut guard).await?;
        // Parallel renders capture exclusively through worker tabs
        // (each loads the URL itself), so loading the main warm tab
        // first would be pure wasted work. Only the serial path
        // (workers_used <= 1) needs the main tab loaded.
        let total_frames = ((duration_s * fps as f64).round().max(1.0)) as u32;
        if effective_workers(workers, total_frames) <= 1 {
            sess.ensure_loaded(url, width, height, true).await?;
        }

        match attempt_encode(
            sess,
            url,
            encoder,
            width,
            height,
            fps,
            duration_s,
            out_path,
            audio,
            capture_format,
            workers,
            progress.clone(),
            start,
        )
        .await
        {
            Ok(report) => Ok(report),
            Err(first_err) if should_fallback_to_x264(encoder, &first_err) => {
                // NVENC unavailable/failed (FFmpeg error only — a CDP
                // worker failure never reaches this branch): drop any
                // partial output and re-render through libx264.
                let _ = std::fs::remove_file(out_path);
                match attempt_encode(
                    sess,
                    url,
                    "libx264",
                    width,
                    height,
                    fps,
                    duration_s,
                    out_path,
                    audio,
                    capture_format,
                    workers,
                    progress,
                    start,
                )
                .await
                {
                    Ok(report) => Ok(report),
                    // A CDP failure on the fallback pass keeps its own
                    // identity; only genuine encoder failures are
                    // reported as the combined FFmpeg message.
                    Err(second_err @ RenderError::Cdp(_)) => Err(second_err),
                    Err(second_err) => Err(RenderError::Ffmpeg(format!(
                        "h264_nvenc failed ({first_err}); libx264 fallback also failed: {second_err}"
                    ))),
                }
            }
            Err(e) => Err(e),
        }
    }
}

/// JS probe checking whether the loaded page is a pure deterministic
/// Canvas 2D scene eligible for the zero-PNG Direct Canvas-to-FFmpeg
/// binary RGBA pipe (all 4 built-in styles qualify; DOM/HTML/CSS/WebGL
/// external projects return `false` and use CDP `Page.captureScreenshot`).
const CANVAS_TURBO_PROBE_JS: &str = r#"(() => {
    if (typeof window.__fpSeek !== 'function') return false;
    const c = document.getElementById('stage') || document.querySelector('canvas');
    if (!c || c.width <= 0 || c.height <= 0) return false;
    const allowed = new Set(['CANVAS', 'SCRIPT', 'STYLE', 'LINK', 'META', 'TITLE', 'NOSCRIPT']);
    for (const el of document.body ? document.body.children : []) {
        if (!allowed.has(el.tagName)) return false;
    }
    try { return !!c.getContext('2d'); } catch { return false; }
})()"#;

fn canvas_turbo_disabled() -> bool {
    std::env::var("FP_DISABLE_CANVAS_TURBO").ok().as_deref() == Some("1")
}

/// Build the JS worker loop that renders `wi, wi+stride, ...` into an
/// offscreen `willReadFrequently` 2D canvas and streams `[u32_le frame | RGBA]`
/// binary frames straight to our loopback WebSocket pipe.
pub fn build_canvas_turbo_js(
    pipe_port: u16,
    width: u32,
    height: u32,
    fps: u32,
    wi: u32,
    stride: u32,
    total_frames: u32,
) -> String {
    format!(
        r#"(async () => {{
            const src = document.getElementById('stage') || document.querySelector('canvas');
            const W = {width}, H = {height}, FPS = {fps};
            const off = document.createElement('canvas');
            off.width = W; off.height = H;
            const offCtx = off.getContext('2d', {{ willReadFrequently: true }});
            const ws = new WebSocket('ws://127.0.0.1:{pipe_port}');
            ws.binaryType = 'arraybuffer';
            await new Promise((res, rej) => {{
                ws.onopen = res;
                ws.onerror = () => rej(new Error('turbo pipe connect failed'));
            }});
            const frameBytes = W * H * 4;
            const pkt = new Uint8Array(4 + frameBytes);
            const dv = new DataView(pkt.buffer);
            const highWater = Math.max(frameBytes * 3, 16 * 1024 * 1024);
            for (let frame = {wi}; frame < {total_frames}; frame += {stride}) {{
                if (ws.readyState !== 1) break;
                window.__fpSeek(frame / FPS);
                offCtx.clearRect(0, 0, W, H);
                offCtx.drawImage(src, 0, 0, W, H);
                const img = offCtx.getImageData(0, 0, W, H);
                dv.setUint32(0, frame, true);
                pkt.set(img.data, 4);
                ws.send(pkt);
                if (ws.bufferedAmount > highWater) {{
                    while (ws.readyState === 1 && ws.bufferedAmount > highWater / 2) {{
                        await new Promise(r => setTimeout(r, 1));
                    }}
                }}
            }}
            while (ws.readyState === 1 && ws.bufferedAmount > 0) {{
                await new Promise(r => setTimeout(r, 1));
            }}
            ws.close();
            return true;
        }})()"#
    )
}

/// Assemble FFmpeg CLI arguments for either raw RGBA (`raw_rgba = true`)
/// or PNG/MJPEG `image2pipe` streaming, with optional AAC audio muxing.
#[allow(clippy::too_many_arguments)]
pub fn build_ffmpeg_args(
    raw_rgba: bool,
    width: u32,
    height: u32,
    fps: u32,
    capture_format: &str,
    audio_file: Option<&Path>,
    encoder: &str,
    out_str: &str,
) -> Vec<String> {
    let enc_args: Vec<&str> = if encoder == "h264_nvenc" {
        vec![
            "-c:v",
            "h264_nvenc",
            "-preset",
            "p4",
            "-cq",
            "20",
            "-pix_fmt",
            "yuv420p",
        ]
    } else if encoder == "libx264" {
        vec![
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "19",
            "-pix_fmt",
            "yuv420p",
        ]
    } else {
        vec!["-c:v", encoder, "-pix_fmt", "yuv420p"]
    };

    let fps_str = fps.to_string();
    let mut cmd_args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
    ];
    if raw_rgba {
        cmd_args.extend([
            "-f".into(),
            "rawvideo".into(),
            "-pix_fmt".into(),
            "rgba".into(),
            "-s".into(),
            format!("{width}x{height}"),
            "-r".into(),
            fps_str,
            "-i".into(),
            "-".into(),
        ]);
    } else {
        let input_codec = if capture_format == "jpeg" { "mjpeg" } else { "png" };
        cmd_args.extend([
            "-f".into(),
            "image2pipe".into(),
            "-vcodec".into(),
            input_codec.into(),
            "-r".into(),
            fps_str,
            "-i".into(),
            "-".into(),
        ]);
    }
    if let Some(audio) = audio_file {
        cmd_args.push("-i".into());
        cmd_args.push(audio.to_string_lossy().to_string());
    }
    cmd_args.extend(enc_args.iter().map(|s| s.to_string()));
    if audio_file.is_some() {
        cmd_args.extend(
            ["-map", "0:v", "-map", "1:a", "-c:a", "aac", "-b:a", "192k", "-shortest"]
                .iter()
                .map(|s| s.to_string()),
        );
    }
    cmd_args.push("-movflags".into());
    cmd_args.push("+faststart".into());
    cmd_args.push(out_str.to_string());
    cmd_args
}

/// Spawn the loopback binary WebSocket acceptor for Direct Canvas Turbo
/// renders. Accepts up to `expected_conns` worker connections and pumps
/// verified `[u32_le frame | RGBA]` packets into `frame_tx`.
fn spawn_turbo_pipe_acceptor(
    listener: tokio::net::TcpListener,
    expected_conns: usize,
    expected_frame_bytes: usize,
    frame_tx: tokio::sync::mpsc::Sender<Result<(u32, Vec<u8>), String>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut reader_tasks = Vec::with_capacity(expected_conns);
        let max_msg = (expected_frame_bytes + 64).max(64 << 20);
        for _ in 0..expected_conns {
            let accept_res =
                tokio::time::timeout(Duration::from_secs(15), listener.accept()).await;
            let Ok(Ok((stream, _))) = accept_res else {
                break;
            };
            let tx = frame_tx.clone();
            reader_tasks.push(tokio::spawn(async move {
                let mut cfg = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default();
                cfg.max_message_size = Some(max_msg);
                cfg.max_frame_size = Some(max_msg);
                let Ok(mut ws) = tokio_tungstenite::accept_async_with_config(stream, Some(cfg)).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    match msg {
                        Message::Binary(data) => {
                            if data.len() == 4 + expected_frame_bytes {
                                let idx = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
                                if tx.send(Ok((idx, data[4..].to_vec()))).await.is_err() {
                                    let _ = ws.close(None).await;
                                    break;
                                }
                            } else {
                                let _ = tx
                                    .send(Err(format!(
                                        "turbo pipe frame size mismatch: got {}, expected {}",
                                        data.len(),
                                        4 + expected_frame_bytes
                                    )))
                                    .await;
                                let _ = ws.close(None).await;
                                break;
                            }
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
            }));
        }
        drop(frame_tx);
        for t in reader_tasks {
            let _ = t.await;
        }
    })
}

/// One encode pass: stream every frame to a fresh FFmpeg process using
/// `encoder`, optionally muxing `audio_file` as AAC alongside the video.
///
/// For pure deterministic Canvas 2D scenes (`window.__fpSeek` + single
/// `<canvas>`), frames stream directly as uncompressed binary RGBA over
/// a loopback WebSocket into `ffmpeg -f rawvideo` (zero PNG encode, zero
/// Base64, zero RAF stall). DOM/HTML/CSS/WebGL projects fall back
/// transparently to multi-tab CDP `Page.captureScreenshot` -> `image2pipe`.
#[allow(clippy::too_many_arguments)]
async fn attempt_encode(
    sess: &mut BrowserSession,
    url: &str,
    encoder: &str,
    width: u32,
    height: u32,
    fps: u32,
    duration_s: f64,
    out_path: &Path,
    audio_file: Option<&Path>,
    capture_format: &str,
    workers: Option<usize>,
    progress: Option<RenderProgressSender>,
    start: std::time::Instant,
) -> RenderResult<RenderReport> {
    // Test override: force the NVENC attempt to fail cleanly (and fast)
    // so the libx264 fallback path is actually exercised in automation.
    if nvenc_forced_failure_from_env(encoder) {
        return Err(RenderError::Ffmpeg(format!(
            "ffmpeg encoder '{encoder}' forced to fail by FP_FORCE_NVENC_FAIL=1 (test override)"
        )));
    }
    let total_frames = ((duration_s * fps as f64).round().max(1.0)) as u32;
    let workers_used = effective_workers(workers, total_frames);
    let out_str = fp_core::clean_path_string(out_path);
    let turbo_allowed = !canvas_turbo_disabled();

    // Open & load worker tabs up front when `workers_used > 1` so we can
    // probe Canvas Turbo eligibility once and reuse the exact same loaded
    // tabs for either the binary RGBA pipe or CDP screenshot capture.
    let mut worker_tabs: Vec<(String, String)> = Vec::new();
    let mut loaded_workers: Vec<TargetSession> = Vec::new();
    let mut worker_error: Option<String> = None;

    if workers_used > 1 {
        for _ in 0..workers_used {
            let created = async {
                let ctx = sess.create_browser_context().await?;
                let tid = sess.create_target_in_context(&ctx).await?;
                Ok::<(String, String), RenderError>((ctx, tid))
            }
            .await;
            match created {
                Ok(pair) => worker_tabs.push(pair),
                Err(e) => {
                    worker_error = Some(format!(
                        "parallel capture worker tab setup failed: {e}"
                    ));
                    break;
                }
            }
        }
        if worker_error.is_none() && worker_tabs.len() == workers_used {
            let debug_port = sess.debug_port;
            let connect_futs = worker_tabs.iter().map(|(_, tid)| {
                let tid = tid.clone();
                let worker_url = url.to_string();
                async move {
                    let mut tab = TargetSession::connect(debug_port, &tid).await?;
                    tab.ensure_loaded(&worker_url, width, height).await?;
                    Ok::<TargetSession, RenderError>(tab)
                }
            });
            for res in futures_util::future::join_all(connect_futs).await {
                match res {
                    Ok(tab) => loaded_workers.push(tab),
                    Err(e) => {
                        if worker_error.is_none() {
                            worker_error = Some(format!("parallel capture worker load failed: {e}"));
                        }
                    }
                }
            }
        }
        if let Some(msg) = worker_error {
            for (ctx, tid) in &worker_tabs {
                sess.close_target(tid).await;
                sess.dispose_browser_context(ctx).await;
            }
            return Err(RenderError::Cdp(msg));
        }
    }

    let use_turbo = if !turbo_allowed {
        false
    } else if workers_used <= 1 {
        sess.eval_js(CANVAS_TURBO_PROBE_JS)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    } else {
        loaded_workers[0]
            .eval_js(CANVAS_TURBO_PROBE_JS)
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };

    let cmd_args = build_ffmpeg_args(
        use_turbo,
        width,
        height,
        fps,
        capture_format,
        audio_file,
        encoder,
        &out_str,
    );

    let mut ff = Command::new(fp_core::resolve_tool_bin("ffmpeg"));
    ff.args(&cmd_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = match ff.spawn() {
        Ok(c) => c,
        Err(e) => {
            for (ctx, tid) in &worker_tabs {
                sess.close_target(tid).await;
                sess.dispose_browser_context(ctx).await;
            }
            return Err(RenderError::Ffmpeg(format!(
                "failed to start ffmpeg encoder '{encoder}': {e}"
            )));
        }
    };
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| RenderError::Ffmpeg("Failed to open ffmpeg stdin".into()))?;

    let writer_cap = if use_turbo { 4 } else { 8 };
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(writer_cap);
    let writer = tokio::spawn(async move {
        let mut stdin = stdin;
        while let Some(bytes) = rx.recv().await {
            if stdin.write_all(&bytes).await.is_err() {
                return Err("ffmpeg stdin pipe closed early".to_string());
            }
        }
        let _ = stdin.shutdown().await;
        Ok::<(), String>(())
    });

    let mut write_failed = false;
    let expected_rgba_bytes = (width as usize) * (height as usize) * 4;

    if use_turbo {
        let pipe_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let pipe_port = pipe_listener.local_addr()?.port();
        let (frame_tx, mut frame_rx) =
            tokio::sync::mpsc::channel::<Result<(u32, Vec<u8>), String>>(12);
        let accept_task = spawn_turbo_pipe_acceptor(
            pipe_listener,
            workers_used,
            expected_rgba_bytes,
            frame_tx,
        );

        let collect_fut = async {
            let mut pending: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
            let mut next_expected: u32 = 0;
            let mut forwarded: u32 = 0;
            let mut local_write_failed = false;
            let mut local_worker_err: Option<String> = None;
            while let Some(item) = frame_rx.recv().await {
                match item {
                    Ok((idx, bytes)) => {
                        pending.insert(idx, bytes);
                        while let Some(bytes) = pending.remove(&next_expected) {
                            if tx.send(bytes).await.is_err() {
                                local_write_failed = true;
                                break;
                            }
                            next_expected += 1;
                            forwarded += 1;
                            if forwarded % 10 == 0 || forwarded == total_frames {
                                if let Some(p) = &progress {
                                    let _ = p.send((forwarded, total_frames));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if local_worker_err.is_none() {
                            local_worker_err = Some(e);
                        }
                    }
                }
                if local_write_failed || local_worker_err.is_some() || forwarded >= total_frames {
                    break;
                }
            }
            if forwarded != total_frames && local_worker_err.is_none() && !local_write_failed {
                local_worker_err = Some(format!(
                    "turbo canvas capture incomplete: forwarded {forwarded}/{total_frames} frames"
                ));
            }
            drop(frame_rx);
            (local_write_failed, local_worker_err)
        };

        if workers_used <= 1 {
            let js = build_canvas_turbo_js(pipe_port, width, height, fps, 0, 1, total_frames);
            let (js_res, (wf, we)) = tokio::join!(
                sess.eval_js_timeout(&js, Duration::from_secs(300)),
                collect_fut
            );
            write_failed = wf;
            worker_error = we;
            if let Err(e) = js_res {
                if worker_error.is_none() && !write_failed {
                    worker_error = Some(format!("turbo canvas worker failed: {e}"));
                }
            }
        } else {
            let stride = workers_used as u32;
            let mut handles = Vec::with_capacity(workers_used);
            for (wi, mut tab) in loaded_workers.into_iter().enumerate() {
                let js = build_canvas_turbo_js(
                    pipe_port,
                    width,
                    height,
                    fps,
                    wi as u32,
                    stride,
                    total_frames,
                );
                handles.push(tokio::spawn(async move {
                    let res = tab
                        .eval_js_timeout(&js, Duration::from_secs(300))
                        .await
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                    let _ = tab.ws.send(Message::Close(None)).await;
                    res
                }));
            }
            let (wf, we) = collect_fut.await;
            write_failed = wf;
            worker_error = we;
            for h in handles {
                if let Ok(Err(e)) = h.await {
                    if worker_error.is_none() && !write_failed {
                        worker_error = Some(format!("turbo canvas worker failed: {e}"));
                    }
                }
            }
        }
        let _ = accept_task.await;
    } else if workers_used <= 1 {
        for frame in 0..total_frames {
            if let Ok(Some(_)) = child.try_wait() {
                write_failed = true;
                break;
            }
            let t = (frame as f64) / (fps as f64);
            sess.seek_for_render(t).await?;
            let frame_bytes = sess.screenshot(capture_format).await?;
            if tx.send(frame_bytes).await.is_err() {
                write_failed = true;
                break;
            }
            let done = frame + 1;
            if done % 10 == 0 || done == total_frames {
                if let Some(p) = &progress {
                    let _ = p.send((done, total_frames));
                }
            }
        }
    } else {
        let (frame_tx, mut frame_rx) =
            tokio::sync::mpsc::channel::<Result<(u32, Vec<u8>), String>>(16);
        let mut handles = Vec::with_capacity(workers_used);
        let stride = workers_used as u32;
        for (wi, mut tab) in loaded_workers.into_iter().enumerate() {
            let worker_format = capture_format.to_string();
            let worker_tx = frame_tx.clone();
            handles.push(tokio::spawn(async move {
                let run = async {
                    let mut frame = wi as u32;
                    while frame < total_frames {
                        let t = (frame as f64) / (fps as f64);
                        tab.seek_for_render(t)
                            .await
                            .map_err(|e| e.to_string())?;
                        let bytes = tab
                            .screenshot(&worker_format)
                            .await
                            .map_err(|e| e.to_string())?;
                        if worker_tx.send(Ok((frame, bytes))).await.is_err() {
                            let _ = tab.ws.send(Message::Close(None)).await;
                            return Ok::<(), String>(());
                        }
                        frame += stride;
                    }
                    let _ = tab.ws.send(Message::Close(None)).await;
                    Ok::<(), String>(())
                }
                .await;
                if let Err(e) = run {
                    let _ = worker_tx.send(Err(e)).await;
                }
            }));
        }
        drop(frame_tx);

        let mut pending: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut next_expected: u32 = 0;
        let mut forwarded: u32 = 0;
        while let Some(item) = frame_rx.recv().await {
            match item {
                Ok((idx, bytes)) => {
                    pending.insert(idx, bytes);
                    while let Some(bytes) = pending.remove(&next_expected) {
                        if tx.send(bytes).await.is_err() {
                            write_failed = true;
                            break;
                        }
                        next_expected += 1;
                        forwarded += 1;
                        if forwarded % 10 == 0 || forwarded == total_frames {
                            if let Some(p) = &progress {
                                let _ = p.send((forwarded, total_frames));
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("parallel capture worker failed: {e}");
                    if worker_error.is_none() {
                        worker_error = Some(format!(
                            "parallel capture worker failed: {e}"
                        ));
                    }
                }
            }
            if write_failed || worker_error.is_some() || forwarded >= total_frames {
                break;
            }
        }
        if forwarded != total_frames {
            eprintln!(
                "parallel capture incomplete: forwarded {forwarded}/{total_frames}"
            );
            if worker_error.is_none() && !write_failed {
                worker_error = Some(format!(
                    "parallel capture incomplete: forwarded {forwarded}/{total_frames} frames"
                ));
            }
        }
        drop(frame_rx);
        for h in handles {
            let _ = h.await;
        }
    }

    for (ctx, tid) in &worker_tabs {
        sess.close_target(tid).await;
        sess.dispose_browser_context(ctx).await;
    }

    drop(tx);
    match writer.await {
        Ok(Ok(())) => {}
        Ok(Err(_)) | Err(_) => write_failed = true,
    }

    let output = child.wait_with_output().await.map_err(|e| {
        RenderError::Ffmpeg(format!("ffmpeg encoder '{encoder}' wait failed: {e}"))
    })?;
    // A CDP worker failure is the root cause even when FFmpeg also
    // exits non-zero on the truncated stream it was fed: report it as
    // `Cdp` so `render_video` never misdiagnoses it as an NVENC
    // failure and retries through libx264.
    if let Some(msg) = worker_error {
        return Err(RenderError::Cdp(msg));
    }
    if !output.status.success() {
        return Err(RenderError::Ffmpeg(format!(
            "ffmpeg encoder '{encoder}' exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if write_failed {
        return Err(RenderError::Ffmpeg(format!(
            "ffmpeg encoder '{encoder}' closed its stdin pipe early"
        )));
    }
    let produced = std::fs::metadata(out_path).map(|m| m.len()).unwrap_or(0);
    if produced == 0 {
        return Err(RenderError::Ffmpeg(format!(
            "ffmpeg encoder '{encoder}' produced no output file"
        )));
    }

    Ok(RenderReport {
        output_path: out_str,
        frames: total_frames,
        fps,
        width,
        height,
        encoder: encoder.to_string(),
        capture_format: capture_format.to_string(),
        elapsed_ms: start.elapsed().as_millis(),
        workers: workers_used,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_sheet_dimensions_cases() {
        // 3x2 grid of 270-wide cells from a 1080x1920 (9:16) viewport.
        let dims = contact_sheet_dimensions(3, 6, 270, 1080, 1920);
        assert_eq!(dims.cols, 3);
        assert_eq!(dims.rows, 2);
        assert_eq!(dims.cell_w, 270);
        assert_eq!(dims.cell_h, 480);
        assert_eq!(dims.pad, 8);
        assert_eq!(dims.sheet_w, 3 * 270 + 4 * 8);
        assert_eq!(dims.sheet_h, 2 * 480 + 3 * 8);

        // 3x3 grid.
        let dims9 = contact_sheet_dimensions(3, 9, 270, 1080, 1920);
        assert_eq!(dims9.rows, 3);
        assert_eq!(dims9.sheet_h, 3 * 480 + 4 * 8);

        // Partial last row still rounds the row count up.
        let dims7 = contact_sheet_dimensions(3, 7, 270, 1080, 1920);
        assert_eq!(dims7.rows, 3);

        // Single tile, degenerate inputs are clamped.
        let single = contact_sheet_dimensions(1, 1, 270, 1080, 1920);
        assert_eq!((single.rows, single.sheet_w, single.sheet_h), (1, 270 + 16, 480 + 16));
        let clamped = contact_sheet_dimensions(0, 0, 0, 0, 0);
        assert_eq!(clamped.cols, 1);
        assert_eq!(clamped.rows, 1);
        assert!(clamped.cell_h >= 1 && clamped.sheet_w >= 1 && clamped.sheet_h >= 1);
    }

    #[test]
    fn timestamp_label_formatting() {
        assert_eq!(format_timestamp_label(0.0), "00.00s");
        assert_eq!(format_timestamp_label(1.5), "01.50s");
        assert_eq!(format_timestamp_label(4.2), "04.20s");
        assert_eq!(format_timestamp_label(9.99), "09.99s");
        assert_eq!(format_timestamp_label(10.0), "10.00s");
        assert_eq!(format_timestamp_label(-3.0), "00.00s");
    }

    #[test]
    fn bitmap_glyphs_are_drawn() {
        // Every digit/dot/s glyph must light at least one pixel.
        for ch in "0123456789.sS:".chars() {
            assert!(glyph_for(ch).iter().any(|row| *row != 0), "glyph '{ch}' empty");
        }
        assert!(glyph_for(' ').iter().all(|row| *row == 0));
        // The dot lives only in the bottom row(s).
        let dot = glyph_for('.');
        assert!(dot[..6].iter().all(|row| *row == 0));
        assert_ne!(dot[6], 0);
    }

    #[test]
    fn timestamp_label_pill_is_dark_with_white_text() {
        let mut img = RgbaImage::from_pixel(320, 560, Rgba([255, 255, 255, 255]));
        let (pill_w, pill_h) = draw_timestamp_label(&mut img, 8, 8, 1.5);
        assert_eq!(format_timestamp_label(1.5), "01.50s");
        assert_eq!((pill_w, pill_h), timestamp_label_size("01.50s"));
        assert!(pill_w > 40 && pill_h >= 20, "pill {pill_w}x{pill_h}");
        assert!(8 + pill_w <= 320 && 8 + pill_h <= 560);

        // A known pill-background pixel (inside padding, left of any glyph).
        let bg = img.get_pixel(8 + 2, 8 + pill_h / 2);
        assert_eq!(*bg, Rgba([13, 15, 20, 255]), "pill background pixel");

        // White text pixels exist inside the pill...
        let mut white = 0u32;
        let mut dark = 0u32;
        for y in 8..8 + pill_h {
            for x in 8..8 + pill_w {
                match img.get_pixel(x, y).0 {
                    [13, 15, 20, 255] => dark += 1,
                    [245, 248, 255, 255] => white += 1,
                    _ => {}
                }
            }
        }
        assert!(dark > 100, "dark pill pixels: {dark}");
        assert!(white > 20, "white glyph pixels: {white}");

        // ...and nothing outside the pill was touched.
        assert_eq!(*img.get_pixel(319, 559), Rgba([255, 255, 255, 255]));
        assert_eq!(*img.get_pixel(8 + pill_w + 4, 8), Rgba([255, 255, 255, 255]));
        assert_eq!(*img.get_pixel(8, 8 + pill_h + 4), Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn nvenc_forced_failure_override_logic() {
        // FP_FORCE_NVENC_FAIL=1 against h264_nvenc forces the failure...
        assert!(nvenc_forced_failure("h264_nvenc", Some("1")));
        // ...but never against the fallback encoder itself...
        assert!(!nvenc_forced_failure("libx264", Some("1")));
        // ...and only the exact "1" value counts.
        assert!(!nvenc_forced_failure("h264_nvenc", None));
        assert!(!nvenc_forced_failure("h264_nvenc", Some("0")));
        assert!(!nvenc_forced_failure("h264_nvenc", Some("true")));
    }

    #[test]
    fn should_fallback_to_x264_only_on_ffmpeg_errors() {
        // NVENC + genuine encoder failure -> retry on CPU.
        let ffmpeg_err = RenderError::Ffmpeg("encoder exited 1".into());
        assert!(should_fallback_to_x264("h264_nvenc", &ffmpeg_err));
        // NVENC + CDP worker failure -> never mask it as an NVENC
        // problem; the caller must surface the Cdp error directly.
        let cdp_err = RenderError::Cdp("worker tab screenshot timeout".into());
        assert!(!should_fallback_to_x264("h264_nvenc", &cdp_err));
        // The fallback encoder itself never falls back again.
        assert!(!should_fallback_to_x264("libx264", &ffmpeg_err));
        assert!(!should_fallback_to_x264("libx264", &cdp_err));
        // Other encoders and other error kinds do not qualify.
        assert!(!should_fallback_to_x264("libsvtav1", &ffmpeg_err));
        let io_err = RenderError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "missing",
        ));
        assert!(!should_fallback_to_x264("h264_nvenc", &io_err));
    }

    #[test]
    fn workers_normalization_and_effective_selection() {
        assert_eq!(normalize_workers(None), 3);
        assert_eq!(normalize_workers(Some(0)), 1);
        assert_eq!(normalize_workers(Some(1)), 1);
        assert_eq!(normalize_workers(Some(2)), 2);
        assert_eq!(normalize_workers(Some(4)), 4);
        assert_eq!(normalize_workers(Some(99)), 4);

        assert_eq!(effective_workers(None, 300), 3);
        assert_eq!(effective_workers(Some(3), 300), 3);
        assert_eq!(effective_workers(Some(3), 6), 3);
        assert_eq!(effective_workers(Some(3), 5), 1);
        assert_eq!(effective_workers(Some(1), 300), 1);
        assert_eq!(effective_workers(Some(4), 7), 1);
        assert_eq!(effective_workers(Some(4), 8), 4);
        assert_eq!(effective_workers(Some(99), 300), 4);
    }

    #[test]
    fn parse_debug_port_cases() {
        assert_eq!(parse_debug_port("ws://127.0.0.1:54321/devtools/browser/abc"), 54321);
        assert_eq!(parse_debug_port("ws://127.0.0.1:9222/devtools/page/xyz"), 9222);
        assert_eq!(parse_debug_port("ws://127.0.0.1/devtools"), 0);
    }

    #[test]
    fn capture_format_normalization() {
        assert_eq!(normalize_capture_format(Some("jpeg")), "jpeg");
        assert_eq!(normalize_capture_format(Some("JPEG")), "jpeg");
        assert_eq!(normalize_capture_format(Some("jpg")), "jpeg");
        assert_eq!(normalize_capture_format(Some("png")), "png");
        assert_eq!(normalize_capture_format(None), "png");
        assert_eq!(normalize_capture_format(Some("webp")), "png");
    }

    #[test]
    fn timestamp_label_pill_has_contrast_border() {
        // On a near-black frame the pill must still read as outlined.
        let mut img = RgbaImage::from_pixel(320, 200, Rgba([5, 5, 8, 255]));
        let (pill_w, pill_h) = draw_timestamp_label(&mut img, 8, 8, 1.5);
        let border = Rgba([62, 72, 92, 255]);
        // Top-edge midpoint and left-edge midpoint follow the outline.
        assert_eq!(*img.get_pixel(8 + pill_w / 2, 8), border, "top border pixel");
        assert_eq!(*img.get_pixel(8, 8 + pill_h / 2), border, "left border pixel");
        assert_eq!(
            *img.get_pixel(8 + pill_w - 1, 8 + pill_h / 2),
            border,
            "right border pixel"
        );
        assert_eq!(
            *img.get_pixel(8 + pill_w / 2, 8 + pill_h - 1),
            border,
            "bottom border pixel"
        );
        // Interior (away from glyphs) stays the dark pill fill.
        assert_eq!(
            *img.get_pixel(8 + 2, 8 + pill_h / 2),
            Rgba([13, 15, 20, 255]),
            "interior pill fill"
        );
        // Border pixels tile the whole perimeter ring.
        let mut border_px = 0u32;
        for y in 8..8 + pill_h {
            for x in 8..8 + pill_w {
                if *img.get_pixel(x, y) == border {
                    border_px += 1;
                }
            }
        }
        assert!(border_px > 100, "border pixels around pill: {border_px}");
    }

    #[test]
    fn png_screenshot_params_use_optimize_for_speed() {
        let png = screenshot_params("png");
        assert_eq!(png["format"], "png");
        assert_eq!(png["optimizeForSpeed"], true);
        assert_eq!(png["fromSurface"], true);
        // Anything that is not jpeg normalizes to the same fast PNG.
        assert_eq!(screenshot_params("webp")["optimizeForSpeed"], true);
        assert_eq!(screenshot_params("PNG")["optimizeForSpeed"], true);
    }

    #[test]
    fn jpeg_screenshot_params_unchanged() {
        let jpg = screenshot_params("jpeg");
        assert_eq!(jpg["format"], "jpeg");
        assert_eq!(jpg["quality"], 92);
        assert_eq!(jpg["fromSurface"], true);
        assert!(jpg.get("optimizeForSpeed").is_none(), "jpeg params: {jpg}");
    }

    #[test]
    fn revision_reload_gating() {
        // Nothing loaded yet: any real revision must reload.
        assert!(rev_needs_reload(NEVER_LOADED_REV, 0));
        assert!(rev_needs_reload(NEVER_LOADED_REV, 7));
        assert_eq!(NEVER_LOADED_REV, u64::MAX);
        // Unchanged revision: warm seek skips the page reload.
        assert!(!rev_needs_reload(0, 0));
        assert!(!rev_needs_reload(5, 5));
        // Any edit bump: reload exactly once at the new revision.
        assert!(rev_needs_reload(5, 6));
        assert!(rev_needs_reload(5, 100));
        // A capture that recorded the new revision is warm again.
        assert!(!rev_needs_reload(6, 6));
    }

    #[test]
    fn screenshot_clip_params_cover_viewport_at_scale() {
        let clip = screenshot_clip_params(1080, 1920, 0.4);
        assert_eq!(clip["x"], 0);
        assert_eq!(clip["y"], 0);
        assert_eq!(clip["width"], 1080);
        assert_eq!(clip["height"], 1920);
        assert_eq!(clip["scale"], 0.4);
        // 432/1080 thumbnail scale used by preview_seek defaults.
        let thumb = screenshot_clip_params(1080, 1920, 432.0 / 1080.0);
        assert_eq!(thumb["scale"].as_f64().unwrap(), 0.4);
    }

    #[test]
    fn timestamp_labels_differ_between_tiles() {
        let mut a = RgbaImage::from_pixel(200, 120, Rgba([200, 200, 200, 255]));
        let mut b = RgbaImage::from_pixel(200, 120, Rgba([200, 200, 200, 255]));
        draw_timestamp_label(&mut a, 0, 0, 0.5);
        draw_timestamp_label(&mut b, 0, 0, 9.5);
        assert_ne!(a.as_raw(), b.as_raw());

        // Drawing is clipped safely at the image edge.
        let mut edge = RgbaImage::from_pixel(40, 30, Rgba([0, 0, 0, 255]));
        let _ = draw_text_label(&mut edge, 30, 20, "01.50s");
    }

    #[test]
    fn ffmpeg_args_cover_raw_rgba_and_image2pipe() {
        let raw = build_ffmpeg_args(
            true,
            1080,
            1920,
            30,
            "png",
            Some(Path::new("audio/mix.wav")),
            "h264_nvenc",
            "out/demo.mp4",
        );
        assert!(raw.windows(2).any(|w| w == ["-f", "rawvideo"]));
        assert!(raw.windows(2).any(|w| w == ["-pix_fmt", "rgba"]));
        assert!(raw.windows(2).any(|w| w == ["-s", "1080x1920"]));
        assert!(raw.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
        assert!(raw.windows(2).any(|w| w == ["-c:a", "aac"]));

        let pipe = build_ffmpeg_args(false, 540, 960, 30, "jpeg", None, "libx264", "out/d.mp4");
        assert!(pipe.windows(2).any(|w| w == ["-f", "image2pipe"]));
        assert!(pipe.windows(2).any(|w| w == ["-vcodec", "mjpeg"]));
        assert!(pipe.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(!pipe.iter().any(|a| a == "-map"));
    }

    #[test]
    fn canvas_turbo_js_embeds_geometry_and_stride() {
        let js = build_canvas_turbo_js(55123, 1080, 1920, 30, 1, 3, 300);
        assert!(js.contains("ws://127.0.0.1:55123"));
        assert!(js.contains("W = 1080, H = 1920, FPS = 30"));
        assert!(js.contains("frame = 1; frame < 300; frame += 3"));
        assert!(js.contains("willReadFrequently: true"));
    }
}
