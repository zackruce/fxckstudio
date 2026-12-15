#![recursion_limit = "256"]

use clap::{Parser, Subcommand};
use fp_core::{
    add_memory_rule, ceil_1dp, clean_path_string, clone_style_from_videos, list_project_files,
    patch_project_file, read_annotations, read_edits, read_file_numbered, read_memory_rules,
    read_script_styles, resolve_audio_file, save_annotations, save_edits, set_audio_file,
    set_project_duration, slugify, update_step_status, write_project_file, LayerEdit,
    StudioRoot, BUILTIN_ARCHETYPES,
};
use fp_qa::audit_video;
use fp_render::audio::{mix_audio, AudioMixRequest, SfxInput};
use base64::Engine;
use fp_render::voice::{generate_voice_dispatch, VoiceRequest};
use fp_render::CdpPool;
mod desktop;

use fp_studio::{start_studio_server, McpHandlerFn, StudioState};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Parser)]
#[command(
    name = "fxckstudio",
    version,
    about = "FxckStudio — Rust + MCP Video Engine (live scrubber + CDP eyes + NVENC render + QA + Qwen3-TTS)"
)]
struct Cli {
    /// Studio root directory containing styles/ and projects/ (defaults to executable workspace or cwd)
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run MCP JSON-RPC server on stdio + live preview HTTP/WS server
    Serve {
        #[arg(long, default_value = "demo-short")]
        project: String,
        #[arg(long, default_value_t = 4173)]
        port: u16,
        /// Launch the live Studio URL in the default browser after binding
        #[arg(long)]
        open: bool,
        /// Never open a GUI window (CI/tests; also `FXCK_HEADLESS=1`)
        #[arg(long)]
        headless: bool,
        /// Also open the Studio in the default browser (fallback/preview)
        #[arg(long)]
        browser: bool,
    },
    /// Run live preview studio server only (native window, or browser with --browser)
    Preview {
        #[arg(long, default_value = "demo-short")]
        project: String,
        #[arg(long, default_value_t = 4173)]
        port: u16,
        /// Launch the live Studio URL in the default browser after binding
        #[arg(long)]
        open: bool,
        /// Never open a GUI window (CI/tests; also `FXCK_HEADLESS=1`)
        #[arg(long)]
        headless: bool,
        /// Also open the Studio in the default browser (fallback/preview)
        #[arg(long)]
        browser: bool,
    },
    /// Render a project via warm headless Chrome/Brave CDP -> FFmpeg (NVENC/x264)
    Render {
        #[arg(long, default_value = "demo-short")]
        project: String,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value = "h264_nvenc")]
        encoder: String,
        #[arg(long, default_value = "png")]
        capture_format: String,
        /// Parallel capture worker tabs in the warm Chromium (1..=4)
        #[arg(long, default_value_t = 3)]
        workers: usize,
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Run native FFprobe/FFmpeg QA audit on a video file
    Qa {
        video: PathBuf,
    },
    /// Print copy-paste-ready MCP client configuration JSON
    /// (or HTTP endpoint details) for this installation
    Config {
        /// MCP client: claude | cursor | muse | codex | opencode | antigravity | openai | http
        #[arg(long, value_parser = ["claude", "cursor", "muse", "codex", "opencode", "antigravity", "openai", "http"])]
        client: String,
        #[arg(long, default_value = "demo-short")]
        project: String,
        #[arg(long, default_value_t = 4173)]
        port: u16,
    },
}

fn detect_root(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(p) = explicit {
        return p;
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("styles").is_dir() || cwd.join("projects").is_dir() {
            return cwd;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        // Handle target/release/fxckstudio.exe -> go up to workspace root
        for anc in exe.ancestors().skip(1).take(4) {
            if anc.join("styles").is_dir() || anc.join("projects").is_dir() {
                return anc.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn resolve_initial_project(root: &StudioRoot, name: &str) -> PathBuf {
    let preferred_existed = root.resolve_project(name).is_ok();
    let any_existed = root
        .list_projects()
        .map(|list| !list.is_empty())
        .unwrap_or(false);
    match root.ensure_initial_project(name) {
        Ok(path) => {
            // Fresh portable bundle (zero projects + styles present):
            // ensure_initial_project just scaffolded the starter project.
            if !preferred_existed && !any_existed && path.join("project.json").is_file() {
                eprintln!(
                    "fxckstudio: auto-scaffolded starter project '{name}' at {}",
                    path.display()
                );
            }
            path
        }
        Err(e) => {
            eprintln!(
                "fxckstudio: warning: could not scaffold starter project '{name}' ({e}); falling back to {}",
                root.projects_dir.join(name).display()
            );
            root.projects_dir.join(name)
        }
    }
}

/// Check whether `127.0.0.1:<port>` is already serving FxckStudio.
async fn probe_running_studio(port: u16) -> bool {
    use tokio::io::AsyncReadExt;
    let Ok(Ok(mut stream)) = tokio::time::timeout(
        std::time::Duration::from_millis(400),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    else {
        return false;
    };
    let req = format!("GET /api/state HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    if stream.write_all(req.as_bytes()).await.is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(400),
        stream.read_to_end(&mut buf),
    )
    .await;
    let text = String::from_utf8_lossy(&buf);
    text.contains("200 OK") && text.contains("preview_url")
}

/// Launch `url` in the user's default browser (`--open` flag).
fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/c", "start", "", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Zero-leakage backstop, installed before anything spawns: every
    // child of this process (headless Chrome trees, the Qwen3-TTS
    // Python daemon + grandchild) joins a Windows Job Object with
    // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, so even a hard kill of
    // fxckstudio.exe (TerminateProcess / Task Manager / proc.kill())
    // makes the kernel reap the entire tree immediately. Graceful
    // exits additionally run StudioState::shutdown (process-tree
    // kill + temp-profile removal) in Serve/Preview/Render below.
    let _ = fp_core::job::install_kill_on_close_job();
    let cli = Cli::parse();
    let root_dir = detect_root(cli.root);
    let headless_env = std::env::var("FXCK_HEADLESS").ok().as_deref() == Some("1");
    let zero_arg_launch = cli.command.is_none();
    let command = cli.command.unwrap_or(Commands::Preview {
        project: "demo-short".to_string(),
        port: 4173,
        open: true,
        headless: false,
        browser: false,
    });

    match command {
        Commands::Preview {
            project,
            port,
            open,
            headless,
            browser,
        } => {
            return run_serve_or_preview(
                root_dir,
                project,
                port,
                open,
                headless,
                browser,
                false,
                zero_arg_launch,
                headless_env,
            );
        }
        Commands::Render {
            project,
            out,
            encoder,
            capture_format,
            workers,
            port,
        } => {
            let runtime = tokio::runtime::Runtime::new()?;
            return runtime.block_on(run_render_command(
                root_dir,
                project,
                out,
                encoder,
                capture_format,
                workers,
                port,
            ));
        }
        Commands::Qa { video } => {
            let runtime = tokio::runtime::Runtime::new()?;
            let report = runtime.block_on(audit_video(&video))?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.passed {
                std::process::exit(2);
            }
        }
        Commands::Config {
            client,
            project,
            port,
        } => {
            let exe = std::env::current_exe()
                .map(|p| clean_path_string(&p))
                .unwrap_or_else(|_| "fxckstudio.exe".to_string());
            let root_clean = clean_path_string(&root_dir);
            match client.to_ascii_lowercase().as_str() {
                "claude" | "cursor" | "muse" | "codex" | "opencode" | "antigravity" => {
                    let cfg = json!({
                        "mcpServers": {
                            "fxckstudio": {
                                "command": exe,
                                "args": [
                                    "--root", root_clean,
                                    "serve",
                                    "--project", project,
                                    "--port", port.to_string()
                                ]
                            }
                        }
                    });
                    println!("{}", serde_json::to_string_pretty(&cfg)?);
                }
                "openai" => {
                    let cfg = json!({
                        "base_url": format!("http://127.0.0.1:{port}/v1"),
                        "api_key": "fxckstudio-local",
                        "models": [
                            "fxckstudio-agent",
                            "codex",
                            "claude",
                            "opencode",
                            "antigravity"
                        ],
                        "example_chat_completions": format!("http://127.0.0.1:{port}/v1/chat/completions")
                    });
                    println!("{}", serde_json::to_string_pretty(&cfg)?);
                }
                "http" => {
                    println!("fxckstudio MCP HTTP endpoint: http://127.0.0.1:{port}/mcp");
                    println!("fxckstudio OpenAI-compatible API: http://127.0.0.1:{port}/v1");
                    println!("fxckstudio Studio URL: http://127.0.0.1:{port}/");
                    println!(
                        "Start the server first: {exe} --root \"{root_clean}\" serve --project {project} --port {port}"
                    );
                    println!(
                        "POST JSON-RPC 2.0 ({{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{{}}}}) to http://127.0.0.1:{port}/mcp"
                    );
                }
                _ => {
                    eprintln!(
                        "unsupported --client '{client}' (expected claude|cursor|muse|codex|opencode|antigravity|openai|http)"
                    );
                    std::process::exit(2);
                }
            }
        }
        Commands::Serve {
            project,
            port,
            open,
            headless,
            browser,
        } => {
            return run_serve_or_preview(
                root_dir,
                project,
                port,
                open,
                headless,
                browser,
                true,
                false,
                headless_env,
            );
        }
    }
    Ok(())
}

/// `serve` (MCP stdio) and `preview` share one lifecycle: bind the
/// studio server on a Tokio runtime owned by the main thread, then
/// either block headlessly (CI/tests) or run the native desktop
/// window on the main thread. In windowed serve mode the stdio
/// reader runs as a runtime task; when stdin hits EOF it signals
/// the window to close, and the window's exit hook aborts the task
/// and reaps Chrome/Qwen pools via `StudioState::shutdown`.
#[allow(clippy::too_many_arguments)]
fn run_serve_or_preview(
    root_dir: PathBuf,
    project: String,
    port: u16,
    open: bool,
    headless_flag: bool,
    browser: bool,
    is_serve: bool,
    zero_arg_launch: bool,
    headless_env: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Runtime::new()?;
    let root = StudioRoot::new(&root_dir)?;
    let proj_dir = resolve_initial_project(&root, &project);
    let mut state = StudioState::new(root, proj_dir.clone(), port);
    let bind_state = state.clone();
    let bind_out = runtime.block_on(async move {
        match start_studio_server(bind_state.clone()).await {
            Ok(addr) => Ok(Some(addr)),
            Err(e)
                if zero_arg_launch
                    && e.kind() == std::io::ErrorKind::AddrInUse
                    && port != 0 =>
            {
                if probe_running_studio(port).await {
                    Ok(None)
                } else {
                    // Another program owns the port: any open port.
                    let mut fallback = bind_state.clone();
                    fallback.port = 0;
                    start_studio_server(fallback).await.map(Some)
                }
            }
            Err(e) => Err(e),
        }
    });
    let bound = match bind_out {
        Ok(Some(addr)) => addr,
        Ok(None) => {
            let url = format!("http://127.0.0.1:{port}/");
            eprintln!("fxckstudio is already running at {url} — opening it.");
            if open || browser {
                open_browser(&url);
            }
            return Ok(());
        }
        Err(e) => {
            runtime.block_on(state.shutdown());
            return Err(Box::new(e));
        }
    };
    state.port = bound.port();
    runtime.block_on(async {
        // Same dispatcher + warm CDP pool behind stdio AND POST /mcp.
        state.set_mcp_handler(make_mcp_handler(state.clone())).await;
    });
    let url = format!("http://{bound}/");
    eprintln!("fxckstudio studio running at {url}");
    eprintln!("MCP HTTP endpoint: http://{bound}/mcp");
    eprintln!("AI Studio Key: {}", state.studio_key);
    eprintln!("Active project: {}", proj_dir.display());

    let headless = headless_flag || headless_env;
    if headless {
        if open || browser {
            open_browser(&url);
        }
        let mut run_err: Option<Box<dyn std::error::Error>> = None;
        if is_serve {
            if let Err(e) = runtime.block_on(run_mcp_stdio(state.clone())) {
                run_err = Some(e);
            }
        } else {
            eprintln!("Press Ctrl+C to stop.");
            if let Err(e) = runtime.block_on(tokio::signal::ctrl_c()) {
                run_err = Some(Box::new(e));
            }
        }
        // Always reap Chrome/Qwen trees + temp profiles, even on error.
        runtime.block_on(state.shutdown());
        return match run_err {
            Some(e) => Err(e),
            None => Ok(()),
        };
    }

    if browser {
        open_browser(&url);
    }
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let (done_tx, _done_rx) = std::sync::mpsc::channel::<()>();
    let task_state = state.clone();
    let join = if is_serve {
        runtime.spawn(async move {
            let _ = run_mcp_stdio(task_state).await;
            let _ = shutdown_tx.send(());
            let _ = done_tx.send(());
        })
    } else {
        runtime.spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = shutdown_tx.send(());
            let _ = done_tx.send(());
        })
    };
    let cell = Arc::new(std::sync::Mutex::new(Some(join)));
    let cleanup = {
        let cell2 = cell.clone();
        let handle = runtime.handle().clone();
        let st = state.clone();
        move || {
            if let Ok(mut guard) = cell2.lock() {
                if let Some(h) = guard.take() {
                    h.abort();
                }
            }
            let st2 = st.clone();
            handle.block_on(async move {
                st2.shutdown().await;
            });
        }
    };
    let data_dir = root_dir.join(".fxckstudio").join("webview");
    let win_res = desktop::run_native_window_with_data_dir(
        url.clone(),
        "FxckStudio — AI Video Studio".to_string(),
        Some(data_dir),
        Some(shutdown_rx),
        Some(Arc::new(cleanup)),
    );
    match win_res {
        // Unreachable in practice: tao's run() exits the process
        // after the cleanup hook above has reaped the pools.
        Ok(()) => Ok(()),
        Err(e) => {
            eprintln!("fxckstudio: native window unavailable ({e}); opening browser instead.");
            open_browser(&url);
            if is_serve {
                if let Ok(mut guard) = cell.lock() {
                    if let Some(h) = guard.take() {
                        let _ = runtime.block_on(h);
                    }
                }
            } else {
                let _ = runtime.block_on(tokio::signal::ctrl_c());
            }
            runtime.block_on(state.shutdown());
            Ok(())
        }
    }
}

async fn run_render_command(
    root_dir: PathBuf,
    project: String,
    out: Option<PathBuf>,
    encoder: String,
    capture_format: String,
    workers: usize,
    port: u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let root = StudioRoot::new(&root_dir)?;
    let proj_dir = root.resolve_project(&project)?;
    let meta = root.inspect_project_dir(&proj_dir)?;
    let state = StudioState::new(root, proj_dir.clone(), port);
    let mut run_err: Option<Box<dyn std::error::Error>> = None;
    match start_studio_server(state.clone()).await {
        Ok(bound) => {
            let url = format!("http://{bound}/project/{}?fplive=1", meta.entry_html);
            let out_path =
                out.unwrap_or_else(|| proj_dir.join("out").join(format!("{}.mp4", meta.name)));
            let audio_file = resolve_audio_file(&proj_dir, &meta);
            let (progress_tx, mut progress_rx) =
                tokio::sync::mpsc::unbounded_channel::<(u32, u32)>();
            let printer = tokio::spawn(async move {
                while let Some((done, total)) = progress_rx.recv().await {
                    eprintln!("render progress {done}/{total}");
                }
            });
            match state
                .cdp
                .render_video(
                    &url,
                    meta.width,
                    meta.height,
                    meta.fps,
                    meta.duration_s,
                    &out_path,
                    Some(&encoder),
                    audio_file.as_deref(),
                    Some(&capture_format),
                    Some(workers),
                    Some(progress_tx),
                )
                .await
            {
                Ok(report) => {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), printer).await;
                    match serde_json::to_string_pretty(&report) {
                        Ok(text) => println!("{text}"),
                        Err(e) => run_err = Some(Box::new(e)),
                    }
                }
                Err(e) => {
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), printer).await;
                    run_err = Some(Box::new(e));
                }
            }
        }
        Err(e) => run_err = Some(Box::new(e)),
    }
    // Always reap Chrome/Qwen trees + temp profiles, even on error.
    state.shutdown().await;
    if let Some(e) = run_err {
        return Err(e);
    }
    Ok(())
}

/// Shared MCP JSON-RPC dispatcher behind both transports: stdio
/// (`run_mcp_stdio`) and the Studio HTTP `POST /mcp` endpoint (via
/// [`make_mcp_handler`] registered into `fp-studio`). Returns `None`
/// for notifications, which expect no reply.
async fn handle_mcp_request(
    req: Value,
    state: &StudioState,
    cdp: &Arc<CdpPool>,
    transport: &str,
) -> Option<Value> {
    let method = req["method"].as_str().unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Track live MCP connection status so the native Studio UI immediately
    // lights up "MCP Connected · <ClientName>" on initialize & tool calls.
    if method == "initialize" {
        let client_name = params["clientInfo"]["name"].as_str();
        let client_ver = params["clientInfo"]["version"].as_str();
        state
            .record_mcp_activity(transport, client_name, client_ver, None)
            .await;
    } else if method == "notifications/initialized" {
        state.record_mcp_activity(transport, None, None, None).await;
        return None;
    } else if method.starts_with("notifications/") {
        return None;
    } else if method == "tools/call" {
        let tool_name = params["name"].as_str();
        state
            .record_mcp_activity(transport, None, None, tool_name)
            .await;
    } else if matches!(
        method,
        "tools/list" | "prompts/list" | "prompts/get" | "resources/list" | "resources/read" | "ping"
    ) {
        state.record_mcp_activity(transport, None, None, None).await;
    }

    let id = req.get("id")?.clone();

    let resp = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {},
                    "prompts": {},
                    "resources": {}
                },
                "instructions": "FxckStudio MCP server. For zero-friction end-to-end production without manual multi-turn ping-pong, prefer studio_produce_short (single-call script -> project -> visuals -> voice -> -15 LUFS mix -> optional render & QA), studio_run_agent (autonomous multi-turn director using Codex/Claude/OpenCode/Antigravity/OpenAI/Gemini/Ollama), studio_fix_annotations (one-call Circle-to-Edit fixer, or inspect manually via preview_get_annotations), and studio_provider_status. When the user wants to pick a style interactively first, call studio_start_short before creating a video (never blindly overwrite demo-short). Read memory_read and studio_get_skill to follow learned user rules.",
                "serverInfo": {
                    "name": "fxckstudio",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        }),
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tool_definitions() }
        }),
        "prompts/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "prompts": prompt_definitions(state) }
        }),
        "prompts/get" => {
            let name = params["name"].as_str().unwrap_or("");
            match prompt_get(state, name) {
                Some(result) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result
                }),
                None => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": format!("Prompt not found: {name}") }
                }),
            }
        }
        "resources/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "resources": resource_definitions(state) }
        }),
        "resources/read" => {
            let uri = params["uri"].as_str().unwrap_or("");
            match resource_read(state, uri) {
                Some(result) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result
                }),
                None => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32602, "message": format!("Resource not found: {uri}") }
                }),
            }
        }
        "tools/call" => {
            let tool_name = params["name"].as_str().unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let result = dispatch_tool(tool_name, &args, state, cdp).await;
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        }),
    };
    Some(resp)
}

/// Build the [`McpHandlerFn`] closure registered into `fp-studio` so
/// HTTP `POST /mcp` runs the exact same dispatcher (and the same
/// warm CDP pool, via `state.cdp`) as stdio.
fn make_mcp_handler(state: StudioState) -> McpHandlerFn {
    let cdp = state.cdp.clone();
    Arc::new(move |req: Value| {
        let state = state.clone();
        let cdp = cdp.clone();
        Box::pin(async move { handle_mcp_request(req, &state, &cdp, "http").await })
    })
}

async fn run_mcp_stdio(state: StudioState) -> Result<(), Box<dyn std::error::Error>> {
    let cdp = state.cdp.clone();
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                write_json_line(&mut stdout, &err).await?;
                continue;
            }
        };

        if let Some(resp) = handle_mcp_request(req, &state, &cdp, "stdio").await {
            write_json_line(&mut stdout, &resp).await?;
        }
    }
    state.mark_mcp_disconnected().await;
    Ok(())
}

async fn write_json_line(
    stdout: &mut tokio::io::Stdout,
    val: &Value,
) -> Result<(), std::io::Error> {
    let mut line = serde_json::to_string(val).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    stdout.write_all(line.as_bytes()).await?;
    stdout.flush().await?;
    Ok(())
}

fn ok_text(val: Value) -> Value {
    let text = if let Some(s) = val.as_str() {
        s.to_string()
    } else {
        serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
    };
    json!({
        "content": [{ "type": "text", "text": text }]
    })
}

fn err_text(msg: impl ToString) -> Value {
    json!({
        "isError": true,
        "content": [{ "type": "text", "text": msg.to_string() }]
    })
}

/// Recursively collect files under `base` (sorted, dirs pruned).
fn collect_files(base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn file_ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Basic media metadata via ffprobe (duration / dimensions / codecs);
/// empty object when ffprobe cannot probe the file (images still
/// report byte size through the caller).
async fn probe_media(path: &Path) -> Value {
    let output = tokio::process::Command::new(fp_core::resolve_tool_bin("ffprobe"))
        .args([
            "-v", "error", "-show_entries",
            "stream=codec_type,codec_name,width,height",
            "-show_entries", "format=duration",
            "-of", "json",
        ])
        .arg(path)
        .output()
        .await;
    let Ok(output) = output else { return json!({}) };
    if !output.status.success() {
        return json!({});
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&output.stdout) else {
        return json!({});
    };
    let mut media = json!({});
    if let Some(d) = parsed["format"]["duration"].as_str().and_then(|s| s.parse::<f64>().ok()) {
        media["duration_s"] = json!(d);
    }
    if let Some(streams) = parsed["streams"].as_array() {
        for stream in streams {
            let kind = stream["codec_type"].as_str().unwrap_or("");
            if kind == "video" {
                media["width"] = stream["width"].clone();
                media["height"] = stream["height"].clone();
                media["video_codec"] = stream["codec_name"].clone();
            } else if kind == "audio" {
                media["audio_codec"] = stream["codec_name"].clone();
            }
        }
    }
    media
}

/// Skill names under `<root>/skills/` (`<name>/SKILL.md` or `<name>.md`).
fn mcp_list_skill_names(root_dir: &Path) -> Vec<String> {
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

/// Read one skill's Markdown by slug-validated name.
fn mcp_read_skill(root_dir: &Path, name: &str) -> Option<String> {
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

/// Built-in MCP prompt (skill) catalog with one-line descriptions.
fn prompt_catalog() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "viral-short-workflow",
            "End-to-end workflow: pick a style with studio_start_short, script, voice, inspect, render, QA.",
        ),
        (
            "style-director",
            "Choose and tune the right of 48 styles (faceless / carousel / ai-editor) for an idea.",
        ),
        (
            "script-writer",
            "Write hook-first viral scripts using the built-in archetypes and learned creator styles.",
        ),
        (
            "circle-note-fixer",
            "Read Circle-to-Correct annotations, fix exactly what was circled, verify with preview_seek.",
        ),
        (
            "carousel-builder",
            "Build 1080x1350 multi-slide carousels: one idea per slide, export every slide as PNG.",
        ),
        (
            "style-cloner",
            "Reverse-engineer a reference video's pacing and palette into a reusable custom style.",
        ),
    ]
}

fn prompt_definitions(state: &StudioState) -> Value {
    let mut names: Vec<String> = prompt_catalog().into_iter().map(|(n, _)| n.to_string()).collect();
    for extra in mcp_list_skill_names(&state.root.root_dir) {
        if !names.contains(&extra) {
            names.push(extra);
        }
    }
    let prompts: Vec<Value> = names
        .iter()
        .map(|n| {
            let desc = prompt_catalog()
                .into_iter()
                .find(|(cn, _)| *cn == n.as_str())
                .map(|(_, d)| d.to_string())
                .unwrap_or_else(|| format!("FxckStudio skill: {n}"));
            json!({ "name": n, "description": desc, "arguments": [] })
        })
        .collect();
    json!(prompts)
}

fn prompt_get(state: &StudioState, name: &str) -> Option<Value> {
    let name = name.trim();
    let known = prompt_catalog().iter().any(|(n, _)| *n == name)
        || mcp_list_skill_names(&state.root.root_dir).iter().any(|n| n.as_str() == name);
    if !known {
        return None;
    }
    let text = mcp_read_skill(&state.root.root_dir, name).unwrap_or_else(|| {
        format!(
            "Follow the FxckStudio '{name}' skill: start with studio_start_short (style pick first), read memory_read for user rules, inspect with preview_seek/contact sheets, then render and pass studio_qa_audit."
        )
    });
    let desc = prompt_catalog()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| d.to_string())
        .unwrap_or_else(|| format!("FxckStudio skill: {name}"));
    Some(json!({
        "description": desc,
        "messages": [
            { "role": "user", "content": { "type": "text", "text": text } }
        ]
    }))
}

fn resource_definitions(state: &StudioState) -> Value {
    let mut resources: Vec<Value> = mcp_list_skill_names(&state.root.root_dir)
        .iter()
        .map(|n| {
            json!({
                "uri": format!("fxckstudio://skills/{n}"),
                "name": format!("Skill: {n}"),
                "mimeType": "text/markdown"
            })
        })
        .collect();
    resources.push(json!({
        "uri": "fxckstudio://memory/rules.json",
        "name": "Persistent memory rules",
        "mimeType": "application/json"
    }));
    json!(resources)
}

fn resource_read(state: &StudioState, uri: &str) -> Option<Value> {
    let uri = uri.trim();
    if uri == "fxckstudio://memory/rules.json" {
        let rules = read_memory_rules(&state.root.root_dir).unwrap_or_default();
        let text = serde_json::to_string_pretty(&json!({ "rules": rules })).ok()?;
        return Some(json!({
            "contents": [
                { "uri": uri, "mimeType": "application/json", "text": text }
            ]
        }));
    }
    if let Some(name) = uri.strip_prefix("fxckstudio://skills/") {
        let text = mcp_read_skill(&state.root.root_dir, name)?;
        return Some(json!({
            "contents": [
                { "uri": uri, "mimeType": "text/markdown", "text": text }
            ]
        }));
    }
    None
}

async fn dispatch_tool(name: &str, args: &Value, state: &StudioState, cdp: &Arc<CdpPool>) -> Value {
    match name {
        "studio_list_styles" => match state.root.list_styles() {
            Ok(styles) => ok_text(json!({ "styles": styles })),
            Err(e) => err_text(e),
        },
        "studio_list_projects" => {
            let active = state.get_project_dir().await;
            match state.root.list_projects() {
                Ok(projects) => ok_text(json!({
                    "active_project": clean_path_string(&active),
                    "studio_url": state.base_url(),
                    "projects": projects
                })),
                Err(e) => err_text(e),
            }
        }
        "studio_open_project" => {
            let Some(proj) = args["project"].as_str() else {
                return err_text("Missing required argument: project");
            };
            match state.root.resolve_project(proj) {
                Ok(dir) => {
                    state.set_project_dir(dir.clone()).await;
                    let meta = state.root.inspect_project_dir(&dir).ok();
                    ok_text(json!({
                        "opened": clean_path_string(&dir),
                        "studio_url": state.base_url(),
                        "preview_url": state.project_live_url(),
                        "project": meta
                    }))
                }
                Err(e) => err_text(e),
            }
        }
        "studio_create_project" => {
            let Some(proj_name) = args["name"].as_str() else {
                return err_text("Missing required argument: name");
            };
            let style_id = args["style_id"].as_str().unwrap_or("kinetic-short");
            match state.root.create_project(proj_name, style_id) {
                Ok(meta) => {
                    state.set_project_dir(PathBuf::from(&meta.path)).await;
                    ok_text(json!({
                        "created": meta,
                        "studio_url": state.base_url()
                    }))
                }
                Err(e) => err_text(e),
            }
        }
        "studio_get_step_guide" => {
            let dir = if let Some(p) = args["project"].as_str() {
                match state.root.resolve_project(p) {
                    Ok(d) => d,
                    Err(e) => return err_text(e),
                }
            } else {
                state.get_project_dir().await
            };
            match state.root.read_step_guide(&dir) {
                Ok(g) => ok_text(g),
                Err(e) => err_text(e),
            }
        }
        "studio_update_step" => {
            let Some(step_id) = args["step_id"].as_str().or_else(|| args["step"].as_str()) else {
                return err_text("Missing required argument: step_id");
            };
            let Some(status) = args["status"].as_str() else {
                return err_text("Missing required argument: status");
            };
            let dir = if let Some(p) = args["project"].as_str() {
                match state.root.resolve_project(p) {
                    Ok(d) => d,
                    Err(e) => return err_text(e),
                }
            } else {
                state.get_project_dir().await
            };
            match update_step_status(&dir, step_id, status) {
                Ok(meta) => {
                    state.broadcast_step_update(&meta.name, step_id, status);
                    ok_text(json!({
                        "project": meta.name,
                        "path": meta.path,
                        "step_id": step_id,
                        "status": status,
                        "steps": meta.steps
                    }))
                }
                Err(e) => err_text(e),
            }
        }
        "project_tree" => {
            let dir = state.get_project_dir().await;
            let rel = args["rel_path"].as_str();
            match list_project_files(&dir, rel) {
                Ok(entries) => ok_text(json!({ "project": clean_path_string(&dir), "files": entries })),
                Err(e) => err_text(e),
            }
        }
        "project_read" => {
            let Some(rel) = args["rel_path"].as_str() else {
                return err_text("Missing required argument: rel_path");
            };
            let start = args["start_line"].as_u64().map(|n| n as usize);
            let end = args["end_line"].as_u64().map(|n| n as usize);
            let dir = state.get_project_dir().await;
            match read_file_numbered(&dir, rel, start, end) {
                Ok(txt) => ok_text(Value::String(txt)),
                Err(e) => err_text(e),
            }
        }
        "project_write" => {
            let (Some(rel), Some(content)) = (args["rel_path"].as_str(), args["content"].as_str()) else {
                return err_text("Missing required arguments: rel_path, content");
            };
            let dir = state.get_project_dir().await;
            fp_core::record_undo_snapshot(&dir, rel, &format!("AI write {rel}"));
            match write_project_file(&dir, rel, content) {
                Ok(full) => {
                    state.broadcast_reload(rel);
                    ok_text(json!({ "written": clean_path_string(&full), "bytes": content.len() }))
                }
                Err(e) => err_text(e),
            }
        }
        "project_patch" => {
            let (Some(rel), Some(old_t), Some(new_t)) = (
                args["rel_path"].as_str(),
                args["old_text"].as_str(),
                args["new_text"].as_str(),
            ) else {
                return err_text("Missing required arguments: rel_path, old_text, new_text");
            };
            let dir = state.get_project_dir().await;
            fp_core::record_undo_snapshot(&dir, rel, &format!("AI patch {rel}"));
            match patch_project_file(&dir, rel, old_t, new_t) {
                Ok(()) => {
                    state.broadcast_reload(rel);
                    ok_text(json!({ "patched": rel }))
                }
                Err(e) => err_text(e),
            }
        }
        "preview_seek" => {
            let time_s = args["time_s"].as_f64().unwrap_or(0.0);
            let capture = args["capture"].as_bool().unwrap_or(true);
            let out_w = args["width"].as_u64().map(|n| n as u32).or(Some(432));
            let dir = state.get_project_dir().await;
            let meta = match state.root.inspect_project_dir(&dir) {
                Ok(m) => m,
                Err(e) => return err_text(e),
            };
            state.broadcast_seek(time_s);

            if !capture {
                return ok_text(json!({ "sought_to": time_s, "studio_url": state.base_url() }));
            }

            let url = format!(
                "http://127.0.0.1:{}/project/{}?fplive=1",
                state.port, meta.entry_html
            );
            // Revision-aware: reloads the warm page only when the
            // workspace changed since the last capture; consecutive
            // seeks on an unchanged scene skip straight to seek+capture.
            let rev = state.revision();
            match cdp
                .capture_frame_rev(&url, time_s, meta.width, meta.height, out_w, rev)
                .await
            {
                Ok(cap) => json!({
                    "content": [
                        {
                            "type": "text",
                            "text": serde_json::to_string_pretty(&json!({
                                "time_s": cap.time_s,
                                "width": cap.width,
                                "height": cap.height,
                                "project": meta.name,
                                "workspace_rev": rev
                            })).unwrap()
                        },
                        {
                            "type": "image",
                            "data": cap.base64,
                            "mimeType": cap.mime
                        }
                    ]
                }),
                Err(e) => err_text(format!("Seek broadcast sent, but CDP capture failed: {e}")),
            }
        }
        "preview_contact_sheet" => {
            let dir = state.get_project_dir().await;
            let meta = match state.root.inspect_project_dir(&dir) {
                Ok(m) => m,
                Err(e) => return err_text(e),
            };
            let cols = args["cols"].as_u64().unwrap_or(3) as u32;
            let rows = args["rows"].as_u64().unwrap_or(3) as u32;
            let cell_w = args["cell_width"].as_u64().unwrap_or(270) as u32;
            let timestamps: Vec<f64> = if let Some(arr) = args["timestamps"].as_array() {
                arr.iter().filter_map(|v| v.as_f64()).collect()
            } else {
                let count = (cols * rows).max(1);
                let dur = meta.duration_s.max(1.0);
                (0..count)
                    .map(|i| {
                        if count == 1 {
                            0.0
                        } else {
                            (i as f64 / (count - 1) as f64) * (dur - 0.05).max(0.0)
                        }
                    })
                    .collect()
            };
            let url = format!(
                "http://127.0.0.1:{}/project/{}?fplive=1",
                state.port, meta.entry_html
            );
            state.broadcast_activity(&format!("Capturing {}x{} contact sheet", cols, rows));
            let rev = state.revision();
            match cdp
                .capture_contact_sheet_rev(&url, &timestamps, cols, cell_w, meta.width, meta.height, rev)
                .await
            {
                Ok(cap) => json!({
                    "content": [
                        {
                            "type": "text",
                            "text": serde_json::to_string_pretty(&json!({
                                "timestamps": timestamps,
                                "width": cap.width,
                                "height": cap.height,
                                "cols": cols
                            })).unwrap()
                        },
                        {
                            "type": "image",
                            "data": cap.base64,
                            "mimeType": cap.mime
                        }
                    ]
                }),
                Err(e) => err_text(e),
            }
        }
        "preview_inspect_scene" => {
            let time_s = args["time_s"].as_f64().unwrap_or(0.0);
            let dir = state.get_project_dir().await;
            let meta = match state.root.inspect_project_dir(&dir) {
                Ok(m) => m,
                Err(e) => return err_text(e),
            };
            let url = format!(
                "http://127.0.0.1:{}/project/{}?fplive=1",
                state.port, meta.entry_html
            );
            let edits = read_edits(&dir).unwrap_or_default();
            let annos = read_annotations(&dir).unwrap_or_default();
            match cdp.inspect_scene(&url, time_s, meta.width, meta.height).await {
                Ok(scene) => ok_text(json!({
                    "scene": scene,
                    "edits": edits,
                    "annotations": annos
                })),
                Err(e) => err_text(e),
            }
        }
        "preview_get_annotations" => {
            let dir = state.get_project_dir().await;
            let clear = args["clear"].as_bool().unwrap_or(false);
            match read_annotations(&dir) {
                Ok(list) => {
                    if clear {
                        let _ = save_annotations(&dir, &[]);
                        state.broadcast_activity("Cleared annotations");
                    }
                    ok_text(json!({ "annotations": list }))
                }
                Err(e) => err_text(e),
            }
        }
        "preview_apply_edit" => {
            let Some(layer_id) = args["layer_id"].as_str() else {
                return err_text("Missing required argument: layer_id");
            };
            let dir = state.get_project_dir().await;
            fp_core::record_undo_snapshot(&dir, "data/fp-edits.json", &format!("AI edit {layer_id}"));
            let mut edits = read_edits(&dir).unwrap_or_default();
            let entry = edits
                .layers
                .entry(layer_id.to_string())
                .or_insert_with(LayerEdit::default);
            if let Some(dx) = args["dx"].as_f64() {
                entry.dx = dx;
            }
            if let Some(dy) = args["dy"].as_f64() {
                entry.dy = dy;
            }
            if let Some(scale) = args["scale"].as_f64() {
                entry.scale = scale;
            }
            if let Some(opacity) = args["opacity"].as_f64() {
                entry.opacity = opacity;
            }
            if let Some(hide) = args["hide"].as_bool() {
                entry.hide = hide;
            }
            if let Some(obj) = args["colors"].as_object() {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        entry.colors.insert(k.clone(), s.to_string());
                    }
                }
            }
            match save_edits(&dir, &edits) {
                Ok(()) => {
                    state.broadcast_reload("data/fp-edits.json");
                    ok_text(json!({ "updated_layer": layer_id, "edits": edits }))
                }
                Err(e) => err_text(e),
            }
        }
        "studio_render" => {
            let dir = state.get_project_dir().await;
            let meta = match state.root.inspect_project_dir(&dir) {
                Ok(m) => m,
                Err(e) => return err_text(e),
            };
            let fps = args["fps"].as_u64().map(|v| v as u32).unwrap_or(meta.fps);
            let width = args["width"].as_u64().map(|v| v as u32).unwrap_or(meta.width);
            let height = args["height"].as_u64().map(|v| v as u32).unwrap_or(meta.height);
            let encoder = args["encoder"].as_str().unwrap_or("h264_nvenc");
            let capture_format = args["capture_format"].as_str().unwrap_or("png");
            let workers = args["workers"].as_u64().map(|v| v as usize);
            let out_path = if let Some(rel) = args["out_file"].as_str() {
                match fp_core::safe_join(&dir, rel) {
                    Ok(p) => p,
                    Err(e) => return err_text(e),
                }
            } else {
                dir.join("out").join(format!("{}.mp4", meta.name))
            };
            let url = format!(
                "http://127.0.0.1:{}/project/{}?fplive=1",
                state.port, meta.entry_html
            );
            let audio_file = resolve_audio_file(&dir, &meta);
            state.broadcast_activity(&format!("Rendering {} ({}x{} @ {}fps via {}, capture={}, workers={})", meta.name, width, height, fps, encoder, capture_format, fp_render::normalize_workers(workers)));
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
            match cdp
                .render_video(
                    &url,
                    width,
                    height,
                    fps,
                    meta.duration_s,
                    &out_path,
                    Some(encoder),
                    audio_file.as_deref(),
                    Some(capture_format),
                    workers,
                    Some(progress_tx),
                )
                .await
            {
                Ok(report) => {
                    state.broadcast_activity(&format!("Render complete: {} ({} ms)", report.output_path, report.elapsed_ms));
                    ok_text(json!(report))
                }
                Err(e) => err_text(e),
            }
        }
        "studio_qa_audit" => {
            let dir = state.get_project_dir().await;
            let video_path = if let Some(p) = args["video_path"].as_str() {
                let pb = PathBuf::from(p);
                if pb.is_absolute() {
                    pb
                } else {
                    match fp_core::safe_join(&dir, p) {
                        Ok(joined) => joined,
                        Err(e) => return err_text(e),
                    }
                }
            } else {
                let meta = state.root.inspect_project_dir(&dir).ok();
                let fname = meta
                    .map(|m| format!("{}.mp4", m.name))
                    .unwrap_or_else(|| "output.mp4".into());
                dir.join("out").join(fname)
            };
            match audit_video(Path::new(&video_path)).await {
                Ok(report) => {
                    // Persist the latest report so GET /api/qa and the
                    // Studio QA pill reflect this audit immediately.
                    let qa_dir = dir.join("qa");
                    if std::fs::create_dir_all(&qa_dir).is_ok() {
                        if let Ok(raw) = serde_json::to_string_pretty(&report) {
                            let _ = std::fs::write(qa_dir.join("report.json"), raw);
                        }
                    }
                    // Live QA pill refresh WITHOUT reloading the preview
                    // iframe (the render did not change, only its verdict).
                    state.broadcast_qa_update(report.passed, report.integrated_lufs);
                    ok_text(json!(report))
                }
                Err(e) => err_text(e),
            }
        }
        "voice_generate" => {
            let Some(text) = args["text"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
            else {
                return err_text("Missing required argument: text");
            };
            let dir = state.get_project_dir().await;
            let voice_name = args["voice_name"].as_str().map(|s| s.to_string());
            let backend = args["backend"].as_str().unwrap_or("auto").to_string();
            let backend_norm = backend.trim().to_ascii_lowercase();
            if !matches!(backend_norm.as_str(), "auto" | "qwen3" | "qwen" | "qwen3-tts" | "sapi" | "windows-sapi") {
                return err_text(format!(
                    "voice_generate: unknown backend '{backend}' (expected auto | qwen3 | sapi)"
                ));
            }
            let speaker = args["speaker"].as_str().map(|s| s.to_string());
            let language = args["language"]
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "English".to_string());
            let instruct = args["instruct"].as_str().map(|s| s.to_string());
            let rate = args["rate"]
                .as_f64()
                .map(|v| v.round() as i32)
                .unwrap_or(0);
            let out_rel = args["out_file"].as_str().unwrap_or("audio/voice.wav");
            let words_rel = args["words_file"].as_str().unwrap_or("data/words.json");
            let out_file = match fp_core::safe_join(&dir, out_rel) {
                Ok(p) => p,
                Err(e) => return err_text(e),
            };
            let words_file = match fp_core::safe_join(&dir, words_rel) {
                Ok(p) => p,
                Err(e) => return err_text(e),
            };
            let update_duration = args["update_duration"].as_bool().unwrap_or(false);
            state.broadcast_activity(&format!(
                "Synthesizing voiceover -> {} + {} (backend {}, speaker {}, rate {})",
                out_rel,
                words_rel,
                backend_norm,
                speaker
                    .as_deref()
                    .or(voice_name.as_deref())
                    .unwrap_or("Aiden"),
                fp_render::voice::clamp_voice_rate(rate)
            ));
            let req = VoiceRequest {
                text: text.to_string(),
                voice_name,
                rate,
                out_wav: out_file.clone(),
                out_words_json: Some(words_file),
                backend,
                speaker,
                language,
                instruct,
                studio_root: Some(state.root.root_dir.clone()),
            };
            match generate_voice_dispatch(&req, Some(&state.tts)).await {
                Ok(report) => {
                    let summary = format!(
                        "Voiceover ready: {} ({:.1}s, {} words, {}, {})",
                        report.output_path,
                        report.duration_s,
                        report.word_count,
                        report.voice_used,
                        report.backend
                    );
                    let exact_duration = report.duration_s;
                    let mut body = json!(report);
                    if update_duration {
                        let new_duration = ceil_1dp(exact_duration);
                        match set_project_duration(&dir, new_duration) {
                            Ok(_) => {
                                body["project_duration_s"] = json!(new_duration);
                                body["updated_duration_s"] = json!(new_duration);
                            }
                            Err(e) => {
                                return err_text(format!(
                                    "voice written, but project.json duration update failed: {e}"
                                ))
                            }
                        }
                    }
                    state.bump_revision();
                    state.broadcast_reload(&words_rel.replace('\\', "/"));
                    state.broadcast_activity(&summary);
                    ok_text(body)
                }
                Err(e) => err_text(e),
            }
        }
        "audio_mix" => {
            let dir = state.get_project_dir().await;
            let resolverel = |rel: &str| -> Result<PathBuf, Value> {
                let trimmed = rel.trim();
                // Shared studio library refs (@sfx/whoosh.wav, @music/…)
                // resolve inside <studio_root>/assets/ via safe_join;
                // plain relative paths stay project-relative.
                if trimmed.starts_with("@sfx/") || trimmed.starts_with("@music/") {
                    fp_core::resolve_library_ref(&state.root.root_dir, trimmed)
                        .map_err(|e| err_text(e))
                } else {
                    fp_core::safe_join(&dir, rel).map_err(|e| err_text(e))
                }
            };
            let voice_file = match args["voice_file"].as_str() {
                Some(rel) => match resolverel(rel) {
                    Ok(p) => Some(p),
                    Err(e) => return e,
                },
                None => None,
            };
            let music_file = match args["music_file"].as_str() {
                Some(rel) => match resolverel(rel) {
                    Ok(p) => Some(p),
                    Err(e) => return e,
                },
                None => None,
            };
            let mut sfx: Vec<SfxInput> = Vec::new();
            if let Some(arr) = args["sfx"].as_array() {
                for item in arr {
                    let Some(rel) = item["file"].as_str() else {
                        return err_text("audio_mix sfx entries require a 'file' path");
                    };
                    let path = match resolverel(rel) {
                        Ok(p) => p,
                        Err(e) => return e,
                    };
                    sfx.push(SfxInput {
                        path,
                        at_s: item["at_s"].as_f64().unwrap_or(0.0),
                        gain_db: item["gain_db"].as_f64().unwrap_or(0.0),
                    });
                }
            }
            if voice_file.is_none() && music_file.is_none() && sfx.is_empty() {
                return err_text(
                    "audio_mix needs at least one of voice_file, music_file, or sfx",
                );
            }
            let out_rel = args["out_file"].as_str().unwrap_or("audio/mix.wav");
            let out_file = match resolverel(out_rel) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let duck_music = args["duck_music"].as_bool().unwrap_or(true);
            let target_lufs = args["target_lufs"].as_f64().unwrap_or(-15.0);
            let music_gain_db = args["music_gain_db"].as_f64();
            state.broadcast_activity(&format!(
                "Mixing audio -> {} (target {:.1} LUFS{})",
                out_rel,
                target_lufs,
                if duck_music { ", ducking music under voice" } else { "" }
            ));
            let req = AudioMixRequest {
                voice_file,
                music_file,
                sfx,
                music_gain_db,
                duck_music,
                target_lufs,
                out_file,
            };
            match mix_audio(&req).await {
                Ok(report) => {
                    // The mix becomes the project's synced track.
                    let audio_rel = out_rel.replace('\\', "/");
                    match set_audio_file(&dir, &audio_rel) {
                        Ok(_) => {
                            state.broadcast_audio_update(&audio_rel, report.measured_lufs);
                            state.broadcast_activity(&format!(
                                "Audio mix ready: {} ({:.1} LUFS target)",
                                audio_rel, report.target_lufs
                            ));
                            let mut body = json!(report);
                            body["audio_file"] = json!(audio_rel);
                            ok_text(body)
                        }
                        Err(e) => err_text(format!(
                            "mixed audio written, but project.json audio_file update failed: {e}"
                        )),
                    }
                }
                Err(e) => err_text(e),
            }
        }
        "asset_list" => {
            let dir = state.get_project_dir().await;
            let project_assets_dir = dir.join("assets");
            let mut project_assets: Vec<Value> = Vec::new();
            if project_assets_dir.is_dir() {
                for path in collect_files(&project_assets_dir) {
                    let rel = path
                        .strip_prefix(&dir)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    project_assets.push(json!({
                        "path": rel,
                        "size": std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                        "ext": file_ext_lower(&path),
                    }));
                }
            }
            let library_root = state.root.assets_dir();
            let mut library: Vec<Value> = Vec::new();
            if library_root.is_dir() {
                for path in collect_files(&library_root) {
                    let rel_inside = path
                        .strip_prefix(&library_root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    let lib_ref = format!("@{rel_inside}");
                    let mut entry = json!({
                        "ref": lib_ref,
                        "path": clean_path_string(&path),
                        "size": std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                        "ext": file_ext_lower(&path),
                    });
                    if file_ext_lower(&path) == "wav" {
                        if let Ok(bytes) = std::fs::read(&path) {
                            if let Some(d) = fp_render::voice::wav_duration_s_from_bytes(&bytes) {
                                entry["duration_s"] = json!(d);
                            }
                        }
                    }
                    library.push(entry);
                }
            }
            ok_text(json!({
                "project": clean_path_string(&dir),
                "project_assets": project_assets.clone(),
                "assets": project_assets,
                "library": library.clone(),
                "library_assets": library,
            }))
        }
        "asset_import" => {
            let Some(dest_rel) = args["dest_rel"].as_str().filter(|s| !s.trim().is_empty()) else {
                return err_text("Missing required argument: dest_rel");
            };
            if !fp_core::is_allowed_asset_path(Path::new(dest_rel)) {
                return err_text(format!(
                    "asset_import: dest_rel '{dest_rel}' extension not allowed (allowed: {})",
                    fp_core::ASSET_EXTENSIONS.join(", ")
                ));
            }
            let dir = state.get_project_dir().await;
            let assets_root = dir.join("assets");
            let dest = match fp_core::safe_join(&assets_root, dest_rel) {
                Ok(p) => p,
                Err(e) => return err_text(e),
            };
            let bytes: Vec<u8> =
                if let Some(encoded) = args["base64_data"].as_str().filter(|s| !s.trim().is_empty()) {
                    let cleaned: String = encoded
                        .split_once(',')
                        .map(|(head, tail)| {
                            if head.starts_with("data:") { tail } else { encoded }
                        })
                        .unwrap_or(encoded)
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .collect();
                    match base64::engine::general_purpose::STANDARD.decode(cleaned.as_bytes()) {
                        Ok(b) => b,
                        Err(e) => return err_text(format!("asset_import: invalid base64_data: {e}")),
                    }
                } else if let Some(source_path) = args["source_path"].as_str().filter(|s| !s.trim().is_empty()) {
                    let source = PathBuf::from(source_path);
                    if !source.is_file() {
                        return err_text(format!("asset_import: source_path not found: {source_path}"));
                    }
                    match std::fs::read(&source) {
                        Ok(b) => b,
                        Err(e) => return err_text(format!("asset_import: could not read source_path: {e}")),
                    }
                } else {
                    return err_text("asset_import requires either base64_data or source_path");
                };
            if let Some(parent) = dest.parent() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return err_text(format!("asset_import: could not create assets directory: {e}"));
                }
            }
            if let Err(e) = std::fs::write(&dest, &bytes) {
                return err_text(format!("asset_import: could not write asset: {e}"));
            }
            let asset_path = dest
                .strip_prefix(&dir)
                .unwrap_or(&dest)
                .to_string_lossy()
                .replace('\\', "/");
            let media = probe_media(&dest).await;
            state.bump_revision();
            state.broadcast_activity(&format!("Asset imported: {asset_path} ({} bytes)", bytes.len()));
            ok_text(json!({
                "asset_path": asset_path.clone(),
                "preview_url": format!("/project/{asset_path}"),
                "bytes": bytes.len(),
                "media": media,
            }))
        }
        "studio_start_short" => {
            let idea = args["idea"].as_str().unwrap_or("").trim();
            let category = args["category"].as_str().unwrap_or("").trim();
            let aspect = args["aspect"].as_str().unwrap_or("").trim();
            let preferred = args["preferred_style"]
                .as_str()
                .or_else(|| args["style_id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let Some(style_id) = preferred else {
                // No style yet: pop the interactive picker in the live
                // studio and return candidates + confirmation guidance.
                state.broadcast_select_style(category, idea);
                let matching: Vec<fp_core::StyleKit> = match state.root.list_styles() {
                    Ok(styles) => styles
                        .into_iter()
                        .filter(|s| category.is_empty() || s.style_category() == category)
                        .collect(),
                    Err(_) => Vec::new(),
                };
                let count = matching.len();
                return ok_text(json!({
                    "needs_style": true,
                    "idea": idea,
                    "category": category,
                    "aspect": aspect,
                    "styles": matching,
                    "instructions": format!("The FxckStudio style picker is now open in the studio window (category: '{}'{}). Ask the user to pick, then call studio_start_short again with preferred_style set to their choice. {count} style(s) match. Never overwrite demo-short blindly.", if category.is_empty() { "faceless" } else { category }, if aspect.is_empty() { String::new() } else { format!(", aspect {aspect}") }),
                }));
            };
            let base_name = args["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    let mut b: String = slugify(idea).chars().take(40).collect();
                    while b.ends_with('-') {
                        b.pop();
                    }
                    if b.is_empty() {
                        "new-short".to_string()
                    } else {
                        b
                    }
                });
            let mut candidate = base_name.clone();
            let mut suffix = 2u32;
            while state.root.resolve_project(&candidate).is_ok() {
                candidate = format!("{base_name}-{suffix}");
                suffix += 1;
            }
            match state.root.create_project(&candidate, style_id) {
                Ok(meta) => {
                    let dir = PathBuf::from(&meta.path);
                    state.set_project_dir(dir.clone()).await;
                    let skill_md = state
                        .root
                        .read_step_guide(&dir)
                        .ok()
                        .and_then(|g| g["skill_md"].as_str().map(|s| s.to_string()))
                        .unwrap_or_default();
                    let rules = read_memory_rules(&state.root.root_dir).unwrap_or_default();
                    state.broadcast_activity(&format!(
                        "studio_start_short: scaffolded '{candidate}' from style '{style_id}'"
                    ));
                    ok_text(json!({
                        "project": meta,
                        "style_id": style_id,
                        "idea": idea,
                        "aspect": aspect,
                        "skill_md": skill_md,
                        "memory_rules": { "rules": rules },
                        "studio_url": state.base_url(),
                        "next_steps": [
                            "Write the hook/script into the project (project_write scene.js or style recipe copy).",
                            "Generate narration with voice_generate (update_duration=true), then audio_mix at -15 LUFS.",
                            "Inspect every frame with preview_seek / preview_contact_sheet before rendering.",
                            "Render with studio_render and pass studio_qa_audit."
                        ]
                    }))
                }
                Err(e) => err_text(e),
            }
        }
        "studio_list_skills" => {
            let names = mcp_list_skill_names(&state.root.root_dir);
            let skills: Vec<Value> = names
                .iter()
                .map(|n| {
                    json!({
                        "name": n,
                        "uri": format!("fxckstudio://skills/{n}"),
                        "prompt": prompt_catalog().iter().any(|(pn, _)| n == pn),
                    })
                })
                .collect();
            ok_text(json!({ "skills": skills }))
        }
        "studio_get_skill" => {
            let Some(name) = args["name"].as_str().filter(|s| !s.trim().is_empty()) else {
                return err_text("Missing required argument: name");
            };
            match mcp_read_skill(&state.root.root_dir, name) {
                Some(content) => ok_text(json!({ "name": name, "content": content })),
                None => err_text(format!("skill '{name}' not found (see studio_list_skills)")),
            }
        }
        "memory_read" => {
            match read_memory_rules(&state.root.root_dir) {
                Ok(rules) => ok_text(json!({ "rules": rules })),
                Err(e) => err_text(e),
            }
        }
        "memory_add_rule" => {
            let Some(rule) = args["rule"].as_str().filter(|s| !s.trim().is_empty()) else {
                return err_text("Missing required argument: rule");
            };
            match add_memory_rule(&state.root.root_dir, rule) {
                Ok(rules) => {
                    state.broadcast_memory_update();
                    state.broadcast_activity("Memory rule saved");
                    ok_text(json!({ "rules": rules }))
                }
                Err(e) => err_text(e),
            }
        }
        "script_list_archetypes" => {
            let builtin: Vec<Value> = BUILTIN_ARCHETYPES
                .iter()
                .map(|(id, blurb)| json!({ "id": id, "name": id, "blurb": blurb, "custom": false }))
                .collect();
            let custom = read_script_styles(&state.root.root_dir).unwrap_or_default();
            ok_text(json!({ "builtin": builtin, "custom": custom, "archetypes": builtin }))
        }
        "style_clone_from_video" => {
            let cname = args["name"]
                .as_str()
                .or_else(|| args["title"].as_str())
                .unwrap_or("");
            let mut paths: Vec<String> = Vec::new();
            for key in ["video_paths", "paths"] {
                if let Some(arr) = args[key].as_array() {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            if !s.trim().is_empty() {
                                paths.push(s.to_string());
                            }
                        }
                    }
                }
            }
            if paths.is_empty() {
                if let Some(single) = args["video_path"].as_str() {
                    if !single.trim().is_empty() {
                        paths.push(single.to_string());
                    }
                }
            }
            match clone_style_from_videos(&state.root, cname, &paths) {
                Ok(report) => {
                    state.broadcast_activity(&format!(
                        "Style Cloner: created {}",
                        report["style_id"].as_str().unwrap_or("style")
                    ));
                    ok_text(report)
                }
                Err(e) => err_text(e),
            }
        }
        "studio_produce_short" => {
            let preq = fp_studio::agent::ProduceShortRequest {
                idea: args["idea"].as_str().unwrap_or("").to_string(),
                script: args["script"].as_str().map(|s| s.to_string()),
                style_id: args["style_id"]
                    .as_str()
                    .or_else(|| args["preferred_style"].as_str())
                    .map(|s| s.to_string()),
                project_name: args["project_name"]
                    .as_str()
                    .or_else(|| args["name"].as_str())
                    .map(|s| s.to_string()),
                aspect: args["aspect"].as_str().map(|s| s.to_string()),
                voice_backend: args["voice_backend"].as_str().map(|s| s.to_string()),
                speaker: args["speaker"].as_str().map(|s| s.to_string()),
                instruct: args["instruct"].as_str().map(|s| s.to_string()),
                provider: args["provider"].as_str().map(|s| s.to_string()),
                model: args["model"].as_str().map(|s| s.to_string()),
                render: args["render"].as_bool(),
                run_qa: args["run_qa"].as_bool(),
                capture_format: args["capture_format"].as_str().map(|s| s.to_string()),
                workers: args["workers"].as_u64().map(|n| n as usize),
            };
            match fp_studio::agent::produce_short_end_to_end(state, preq).await {
                Ok(report) => ok_text(report),
                Err(e) => err_text(e),
            }
        }
        "studio_run_agent" => {
            let prompt = args["prompt"].as_str().unwrap_or("").trim().to_string();
            if prompt.is_empty() {
                return err_text("prompt cannot be empty");
            }
            let areq = fp_studio::agent::AutonomousAgentRequest {
                prompt,
                provider: args["provider"].as_str().map(|s| s.to_string()),
                model: args["model"].as_str().map(|s| s.to_string()),
                max_turns: args["max_turns"].as_u64().map(|n| n as usize),
                system_prompt: args["system_prompt"].as_str().map(|s| s.to_string()),
                history: Vec::new(),
            };
            match fp_studio::agent::run_autonomous_agent(state, areq).await {
                Ok(res) => ok_text(json!(res)),
                Err(e) => err_text(e),
            }
        }
        "studio_fix_annotations" => {
            let provider = args["provider"].as_str().map(|s| s.to_string());
            let model = args["model"].as_str().map(|s| s.to_string());
            let max_turns = args["max_turns"].as_u64().map(|n| n as usize);
            match fp_studio::agent::fix_annotations_end_to_end(state, provider, model, max_turns)
                .await
            {
                Ok(res) => ok_text(res),
                Err(e) => err_text(e),
            }
        }
        "studio_provider_status" => {
            let saved = fp_studio::providers::load_api_config(&state.root.root_dir);
            let saved_clone = saved.clone();
            let providers = tokio::task::spawn_blocking(move || {
                fp_studio::providers::list_provider_statuses(&saved_clone)
            })
            .await
            .unwrap_or_default();
            let any_ready = providers.iter().any(|p| p.ready);
            ok_text(json!({
                "any_ready": any_ready,
                "configured_provider": saved.provider,
                "openai_endpoint": format!("http://127.0.0.1:{}/v1", state.port),
                "mcp_endpoint": format!("http://127.0.0.1:{}/mcp", state.port),
                "providers": providers,
            }))
        }
        _ => err_text(format!("Unknown tool: {name}")),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "studio_list_styles",
            "description": "List available video styles (kit.json metadata and step pipelines).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "studio_list_projects",
            "description": "List video projects in the workspace and show the active project and live studio URL.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "studio_open_project",
            "description": "Switch the active project in the live preview studio.",
            "inputSchema": {
                "type": "object",
                "properties": { "project": { "type": "string" } },
                "required": ["project"]
            }
        },
        {
            "name": "studio_create_project",
            "description": "Scaffold a new video project from a style template and open it in the live studio.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "style_id": { "type": "string", "default": "kinetic-short" }
                },
                "required": ["name"]
            }
        },
        {
            "name": "studio_get_step_guide",
            "description": "Read the active project's SKILL.md directing rules and step checklist.",
            "inputSchema": {
                "type": "object",
                "properties": { "project": { "type": "string" } }
            }
        },
        {
            "name": "studio_update_step",
            "description": "Update a checklist step status (pending | in_progress | done) in project.json and broadcast a live WebSocket refresh so the Studio checklist updates in real time.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "step_id": { "type": "string" },
                    "status": { "type": "string", "enum": ["pending", "in_progress", "done"] },
                    "project": { "type": "string" }
                },
                "required": ["step_id", "status"]
            }
        },
        {
            "name": "project_tree",
            "description": "List files and byte sizes inside the active video project.",
            "inputSchema": {
                "type": "object",
                "properties": { "rel_path": { "type": "string" } }
            }
        },
        {
            "name": "project_read",
            "description": "Read a line-numbered text file inside the active video project.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rel_path": { "type": "string" },
                    "start_line": { "type": "integer" },
                    "end_line": { "type": "integer" }
                },
                "required": ["rel_path"]
            }
        },
        {
            "name": "project_write",
            "description": "Create or overwrite a file in the active video project and trigger instant same-frame preview hot-reload.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rel_path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["rel_path", "content"]
            }
        },
        {
            "name": "project_patch",
            "description": "Replace a unique text snippet in a project file and trigger live preview hot-reload.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "rel_path": { "type": "string" },
                    "old_text": { "type": "string" },
                    "new_text": { "type": "string" }
                },
                "required": ["rel_path", "old_text", "new_text"]
            }
        },
        {
            "name": "preview_seek",
            "description": "Seek the live preview to time_s and return the rendered frame as an MCP PNG image block.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "time_s": { "type": "number" },
                    "width": { "type": "integer", "description": "Output image width (default 432)" },
                    "capture": { "type": "boolean", "default": true }
                },
                "required": ["time_s"]
            }
        },
        {
            "name": "preview_contact_sheet",
            "description": "Capture multiple keyframes across the Short and return a single stitched grid PNG image for fast pacing/framing review.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "timestamps": { "type": "array", "items": { "type": "number" } },
                    "cols": { "type": "integer", "default": 3 },
                    "rows": { "type": "integer", "default": 3 },
                    "cell_width": { "type": "integer", "default": 270 }
                }
            }
        },
        {
            "name": "preview_inspect_scene",
            "description": "Inspect active shots, drawn layers, fp-edits.json overrides, and user annotations at time_s.",
            "inputSchema": {
                "type": "object",
                "properties": { "time_s": { "type": "number", "default": 0.0 } }
            }
        },
        {
            "name": "preview_get_annotations",
            "description": "Read user Circle-to-Edit annotations (timestamp, normalized coordinates, note) left in the live preview UI.",
            "inputSchema": {
                "type": "object",
                "properties": { "clear": { "type": "boolean", "default": false } }
            }
        },
        {
            "name": "preview_apply_edit",
            "description": "Apply non-destructive layer position/scale/opacity/color overrides into data/fp-edits.json and hot-reload preview.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "layer_id": { "type": "string" },
                    "dx": { "type": "number" },
                    "dy": { "type": "number" },
                    "scale": { "type": "number" },
                    "opacity": { "type": "number" },
                    "hide": { "type": "boolean" },
                    "colors": { "type": "object", "additionalProperties": { "type": "string" } }
                },
                "required": ["layer_id"]
            }
        },
        {
            "name": "studio_render",
            "description": "Render the active project straight from warm headless Chrome/Brave CDP into FFmpeg (h264_nvenc or libx264) with zero temp disk frames. capture_format 'jpeg' (CDP JPEG q92 -> mjpeg) renders much faster draft previews; default 'png' is lossless. workers (default 3, 1..=4) captures frames in parallel across that many tabs inside the single warm Chromium; progress is broadcast to the Studio UI.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "out_file": { "type": "string" },
                    "fps": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "encoder": { "type": "string", "enum": ["h264_nvenc", "libx264"], "default": "h264_nvenc" },
                    "capture_format": { "type": "string", "enum": ["png", "jpeg"], "default": "png" },
                    "workers": { "type": "integer", "default": 3, "description": "Parallel CDP capture tabs (1..=4, default 3)" }
                }
            }
        },
        {
            "name": "studio_qa_audit",
            "description": "Run native Rust FFprobe/FFmpeg QA audit (resolution, fps, black frames, frozen segments, LUFS loudness, true peak).",
            "inputSchema": {
                "type": "object",
                "properties": { "video_path": { "type": "string" } }
            }
        },
        {
            "name": "audio_mix",
            "description": "Mix project audio stems (voice + optional ducked music bed + timed SFX) into one loudness-normalized 48 kHz stereo WAV via FFmpeg filter_complex + two-pass EBU R128 loudnorm (measure, then linear), set it as the project's audio_file in project.json, and broadcast a live Studio audio_update event.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "voice_file": { "type": "string", "description": "Project-relative voice stem, e.g. audio/voice.wav" },
                    "music_file": { "type": "string", "description": "Project-relative music bed stem, e.g. audio/music.wav" },
                    "sfx": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file": { "type": "string", "description": "Project-relative path or shared library ref @sfx/whoosh.wav / @sfx/impact.wav (built-in starter SFX pack under assets/sfx/)" },
                                "at_s": { "type": "number" },
                                "gain_db": { "type": "number" }
                            },
                            "required": ["file"]
                        }
                    },
                    "music_gain_db": { "type": "number", "description": "Default -14 with a voice, -6 for music-only" },
                    "duck_music": { "type": "boolean", "default": true },
                    "target_lufs": { "type": "number", "default": -15.0 },
                    "out_file": { "type": "string", "default": "audio/mix.wav" }
                }
            }
        },
        {
            "name": "voice_generate",
            "description": "Generate a zero-API-key voiceover from text: 48 kHz stereo WAV plus exact word-level timings JSON ([{word, start, end}]) for word-synced captions. backend 'auto' (default) uses local Qwen3-TTS (warm VRAM daemon, faster-whisper alignment) when .venv-tts is installed and falls back to Windows SAPI otherwise; 'qwen3' forces the neural engine, 'sapi' forces System.Speech. Qwen3 speaker (alias voice_name) defaults to 'Aiden', language 'English', optional instruct delivery direction; SAPI rate -5..=5 (default 0), voice_name substring match. update_duration syncs project.json duration_s to ceil_1dp(voice duration). Broadcasts reload (data/words.json) + activity to the Studio.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Narration script to speak" },
                    "backend": { "type": "string", "enum": ["auto", "qwen3", "sapi"], "default": "auto", "description": "auto = Qwen3-TTS when .venv-tts exists else Windows SAPI; qwen3 = local neural voice; sapi = Windows SAPI" },
                    "speaker": { "type": "string", "default": "Aiden", "description": "Qwen3-TTS speaker (e.g. Aiden); alias of voice_name for the qwen3 backend" },
                    "voice_name": { "type": "string", "description": "Alias of speaker (Qwen3) or substring of an installed SAPI voice name, e.g. Zira or Hazel" },
                    "language": { "type": "string", "default": "English" },
                    "instruct": { "type": "string", "description": "Optional Qwen3 delivery instruction, e.g. 'Energetic, crisp YouTube Shorts storyteller'" },
                    "rate": { "type": "integer", "default": 0, "minimum": -5, "maximum": 5, "description": "SAPI rate only" },
                    "out_file": { "type": "string", "default": "audio/voice.wav" },
                    "words_file": { "type": "string", "default": "data/words.json" },
                    "update_duration": { "type": "boolean", "default": false, "description": "When true, set project.json duration_s to ceil_1dp(generated duration)" }
                },
                "required": ["text"]
            }
        },
        {
            "name": "asset_list",
            "description": "List the active project's assets/ files (path, size, ext) and the shared studio library under <studio_root>/assets/ (@sfx/…, @music/…) with sizes and WAV durations.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "asset_import",
            "description": "Import a media file into the active project's assets/: dest_rel (relative inside assets/, allow-listed extensions png/jpg/jpeg/webp/svg/mp4/webm/wav/mp3/ogg/glb/gltf/ttf/otf/woff/woff2) plus either source_path (local file to copy) or base64_data. Writes safely via safe_join, probes ffprobe metadata, broadcasts Studio activity, returns {asset_path, preview_url, bytes, media}.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dest_rel": { "type": "string", "description": "Destination relative to project assets/, e.g. hero.png or broll/clip1.mp4" },
                    "source_path": { "type": "string", "description": "Local source file path to copy (mutually exclusive with base64_data)" },
                    "base64_data": { "type": "string", "description": "Base64-encoded file bytes (mutually exclusive with source_path)" }
                },
                "required": ["dest_rel"]
            }
        },
        {
            "name": "studio_start_short",
            "description": "Start a new video the interactive way: call BEFORE creating any video. Without preferred_style, broadcasts a live select_style event so the user picks a style in the studio window (pre-filtered by category) and returns matching styles + confirmation instructions. With preferred_style (or style_id), scaffolds a fresh unique project, opens it live, and returns {project, skill_md, memory_rules, next_steps}. Never blindly overwrite demo-short.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "idea": { "type": "string", "description": "The video idea/hook in the user's words" },
                    "category": { "type": "string", "enum": ["faceless", "carousel", "ai-editor"], "description": "Style category filter for the picker" },
                    "preferred_style": { "type": "string", "description": "Confirmed style id from studio_list_styles / picker (alias: style_id)" },
                    "style_id": { "type": "string", "description": "Alias of preferred_style" },
                    "name": { "type": "string", "description": "Project name (defaults to a slug of idea, uniquified)" },
                    "aspect": { "type": "string", "description": "9:16 | 4:5 | 16:9 hint echoed back for planning" }
                }
            }
        },
        {
            "name": "studio_list_skills",
            "description": "List all built-in + user-created skills in skills/ (viral-short-workflow, style-director, script-writer, circle-note-fixer, carousel-builder, style-cloner).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "studio_get_skill",
            "description": "Read a skill's full Markdown instructions by name (see studio_list_skills).",
            "inputSchema": {
                "type": "object",
                "properties": { "name": { "type": "string" } },
                "required": ["name"]
            }
        },
        {
            "name": "memory_read",
            "description": "Read persistent user rules & learned preferences from <root>/memory/rules.json. Always read before directing a video.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "memory_add_rule",
            "description": "Append a persistent user rule (e.g. 'Never use purple neon gradients; keep captions large and bold') to <root>/memory/rules.json and broadcast a live UI update.",
            "inputSchema": {
                "type": "object",
                "properties": { "rule": { "type": "string" } },
                "required": ["rule"]
            }
        },
        {
            "name": "script_list_archetypes",
            "description": "List built-in viral scripting archetypes (Explainer, Story Arc, Blunt Take, Tier List, Docu Mystery, Long Format) plus user-saved custom styles from memory/script-styles.json.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "style_clone_from_video",
            "description": "Style Cloner: analyze 1-5 local MP4 references with ffprobe + ffmpeg scene-cut detection (threshold 0.32) + mid-frame palette sampling, then create styles/custom-<name>/ (kit.json, SKILL.md, template/) that immediately appears in studio_list_styles and the Styles page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Display name for the cloned style, e.g. 'Neon Courtroom'" },
                    "video_paths": { "type": "array", "items": { "type": "string" }, "description": "1-5 local MP4 paths (absolute, or relative to studio root)" },
                    "video_path": { "type": "string", "description": "Single reference video path (alias)" }
                },
                "required": ["name", "video_paths"]
            }
        },
        {
            "name": "studio_produce_short",
            "description": "Single-call end-to-end Short production pipeline (no manual multi-turn ping-pong): writes or uses script -> scaffolds project -> syncs visuals/style.json -> synthesizes voiceover + word timings (Qwen3/SAPI) -> mixes audio to -15 LUFS with @sfx/ -> optionally renders MP4 and runs QA audit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "idea": { "type": "string", "description": "Video idea or topic (required)" },
                    "script": { "type": "string", "description": "Optional exact spoken narration script (skips LLM script generation)" },
                    "style_id": { "type": "string", "description": "Style id from studio_list_styles (default: kinetic-short or carousel)" },
                    "project_name": { "type": "string", "description": "Optional project slug (auto-generated from idea if omitted)" },
                    "aspect": { "type": "string", "description": "9:16 | 4:5 | 16:9" },
                    "voice_backend": { "type": "string", "description": "auto | qwen | sapi" },
                    "speaker": { "type": "string", "description": "Voice speaker name (default: Aiden)" },
                    "instruct": { "type": "string", "description": "Optional Qwen3-TTS speaking style instruction" },
                    "provider": { "type": "string", "description": "Optional LLM provider override: codex | claude | opencode | antigravity | openai | openai-compatible | gemini | ollama" },
                    "model": { "type": "string", "description": "Optional model override" },
                    "render": { "type": "boolean", "description": "Also render the final MP4 via headless Chrome + NVENC/x264 (default: false)" },
                    "run_qa": { "type": "boolean", "description": "Run fp-qa audit after render (default: true when render=true)" },
                    "capture_format": { "type": "string", "description": "jpeg | png | raw (default: jpeg)" },
                    "workers": { "type": "integer", "description": "Parallel CDP capture workers 1-4 (default: 3)" }
                },
                "required": ["idea"]
            }
        },
        {
            "name": "studio_run_agent",
            "description": "Run FxckStudio's autonomous multi-turn tool-calling director agent on a prompt until completion (up to max_turns), using Codex, Claude, OpenCode, Antigravity, OpenAI, Gemini, or Ollama. Eliminates repeated manual MCP calls.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Goal or editing instruction for the autonomous agent" },
                    "provider": { "type": "string", "description": "Optional provider override: codex | claude | opencode | antigravity | openai | openai-compatible | gemini | ollama" },
                    "model": { "type": "string", "description": "Optional model override" },
                    "max_turns": { "type": "integer", "description": "Maximum autonomous tool-calling turns (1-24, default 12)" },
                    "system_prompt": { "type": "string", "description": "Optional extra system instructions" }
                },
                "required": ["prompt"]
            }
        },
        {
            "name": "studio_fix_annotations",
            "description": "Read all open Circle-to-Edit annotations on the active project and run the autonomous agent to apply and verify every fix in a single call.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "provider": { "type": "string", "description": "Optional provider override" },
                    "model": { "type": "string", "description": "Optional model override" },
                    "max_turns": { "type": "integer", "description": "Maximum turns (default 10)" }
                }
            }
        },
        {
            "name": "studio_provider_status",
            "description": "Report live availability of all AI providers (Codex, Claude, OpenCode, Antigravity, OpenAI, OpenAI-compatible, Gemini, Ollama) including detected local CLIs, configured keys, and the local OpenAI-compatible /v1 endpoint URL.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}
