//! Native FxckStudio desktop window (`tao` + `wry` / WebView2).
//!
//! The event loop must be created and run on the main thread
//! (Windows/Win32 GUI requirement); `main()` owns the Tokio runtime
//! and calls into this module from the main thread while stdio MCP
//! and the HTTP studio server run on runtime worker threads.

use std::path::PathBuf;
use std::sync::Arc;
use tao::dpi::{LogicalSize, PhysicalPosition, Position};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;

#[derive(Debug)]
pub enum UserEvent {
    Quit,
}

/// Run the native desktop window at `url` (spec-shaped entry point;
/// the WebView2 profile defaults to `<cwd>/.fxckstudio/webview/`).
/// Kept as the public embedder API; `main()` uses the explicit
/// data-dir form below.
#[allow(dead_code)]
pub fn run_native_window(
    url: String,
    title: String,
    shutdown_rx: Option<tokio::sync::oneshot::Receiver<()>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".fxckstudio")
        .join("webview");
    run_native_window_with_data_dir(url, title, Some(data_dir), shutdown_rx, None)
}

/// Full form used by `main()`: explicit WebView2 user-data folder
/// plus an optional synchronous `cleanup` hook invoked on the main
/// thread right before exit (AO: reap Chrome/TTS pools via the
/// Tokio runtime handle while the process still exists).
pub fn run_native_window_with_data_dir(
    url: String,
    title: String,
    data_dir: Option<PathBuf>,
    shutdown_rx: Option<tokio::sync::oneshot::Receiver<()>>,
    cleanup: Option<Arc<dyn Fn() + Send + Sync>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let mut logical_w: f64 = 1440.0;
    let mut logical_h: f64 = 900.0;
    let mut initial_pos: Option<Position> = None;
    if let Some(monitor) = event_loop.primary_monitor() {
        let size = monitor.size();
        let pos = monitor.position();
        let sf = monitor.scale_factor().max(1.0);
        let mon_lw = (size.width as f64) / sf;
        let mon_lh = (size.height as f64) / sf;
        logical_w = logical_w.min((mon_lw * 0.90).max(1024.0));
        logical_h = logical_h.min((mon_lh * 0.88).max(680.0));
        let phys_w = (logical_w * sf).round() as i32;
        let phys_h = (logical_h * sf).round() as i32;
        let x = pos.x + ((size.width as i32) - phys_w).max(0) / 2;
        let y = pos.y + ((size.height as i32) - phys_h).max(0) / 2;
        initial_pos = Some(Position::Physical(PhysicalPosition::new(x, y)));
    }
    let mut window_builder = WindowBuilder::new()
        .with_title(title)
        .with_inner_size(LogicalSize::new(logical_w, logical_h))
        .with_min_inner_size(LogicalSize::new(1024.0, 680.0));
    if let Some(p) = initial_pos {
        window_builder = window_builder.with_position(p);
    }
    let window = window_builder.build(&event_loop)?;
    set_dark_title_bar(&window);

    if let Some(dir) = &data_dir {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut web_context = wry::WebContext::new(data_dir.clone());
    let builder = wry::WebViewBuilder::new_with_web_context(&mut web_context)
        .with_background_color((12, 12, 14, 255))
        .with_url(url)
        .with_devtools(true);
    let webview = build_webview(builder, &window)
        .map_err(|e| -> Box<dyn std::error::Error> { format!("failed to create WebView2: {e}").into() })?;

    if let Some(rx) = shutdown_rx {
        std::thread::spawn(move || {
            let _ = rx.blocking_recv();
            let _ = proxy.send_event(UserEvent::Quit);
        });
    }

    let _keep_alive = (window, webview, web_context);
    event_loop.run(move |event, _target, control_flow| {
        let _ = &_keep_alive;
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Quit) => {
                if let Some(cleanup) = &cleanup {
                    cleanup();
                }
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if let Some(cleanup) = &cleanup {
                    cleanup();
                }
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

#[cfg(not(unix))]
fn build_webview(
    builder: wry::WebViewBuilder<'_>,
    window: &tao::window::Window,
) -> wry::Result<wry::WebView> {
    builder.build(window)
}

#[cfg(unix)]
fn build_webview(
    builder: wry::WebViewBuilder<'_>,
    window: &tao::window::Window,
) -> wry::Result<wry::WebView> {
    #[cfg(target_os = "macos")]
    {
        builder.build(window)
    }
    #[cfg(not(target_os = "macos"))]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let vbox = window.default_vbox().ok_or(wry::Error::InitScriptError)?;
        builder.build_gtk(&vbox)
    }
}

/// Blend the native window chrome with the matte-charcoal studio
/// (`#0c0c0e`) via the zero-dependency Win32 immersive dark-mode
/// title-bar attribute (`DWMWA_USE_IMMERSIVE_DARK_MODE = 20`).
#[cfg(windows)]
fn set_dark_title_bar(window: &tao::window::Window) {
    use tao::platform::windows::WindowExtWindows;
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attr: u32,
            value: *const i32,
            size: u32,
        ) -> i32;
    }
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let value: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            window.hwnd(),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &value as *const i32,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(windows))]
fn set_dark_title_bar(_window: &tao::window::Window) {}
