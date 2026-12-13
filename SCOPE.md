# FxckStudio v1.0 — Rust + MCP Video Engine

## Overview

`FxckStudio` (binary `fxckstudio.exe`, workspace version `1.0.0`) is a commercial-grade, single-binary Rust video studio and Model Context Protocol (MCP) server inside `<STUDIO_ROOT>\`.

It delivers:
- **Real-time browser preview & scrubbing** (`hf-parent` / `fp-parent` `?fplive=1` compatible) with frame stepping (`←`/`→`), 1s jumps (`Shift+←/→`), shot markers, instant same-frame hot-reload, Follow-AI / Independent scrubber lock, **Circle-to-Edit** visual annotations, **synced browser audio playback** (`<audio id="project-audio">` driven by `project.audio_file`, lockstep play/pause/seek with a Mute/Unmute toggle), one-click **Reset Edits** (`POST /api/edits/reset`, with the active `fp-edits.json` layer count shown in the right panel), and live `qa_update` WebSocket events that refresh the QA pill without reloading the preview iframe. The header toolbar adds **Render MP4** (`POST /api/render`) and **Run QA** (`POST /api/qa`) buttons with a slim translucent progress bar driven by `render_progress` WS events; saved open Circle-to-Edit annotations render as translucent pulsing rings on the preview (`#anno-overlay`, note tooltip) while `|state.time - anno.time_s| <= 0.35`; synced audio survives canvas loop wraps (a `d.time < lastFrameTime - 0.5` wrap resyncs `projectAudio.currentTime` and replays) and reloads fresh mixes via `audio_update` events + `?v=<audio_mtime_ms>` URLs. Both `preview` and `serve` accept `--open` to launch the Studio URL in the default browser right after binding. The header toolbar also adds **+ New** — a translucent Liquid Glass modal (`btn-new-project` / `new-project-modal`) whose style picker is populated from `GET /api/styles` with a live blurb preview, creating via `POST /api/projects/create` and letting the WS `switched project` event load the new project cleanly at `0.0s` — and **MCP Config** (`btn-mcp-config` / `mcp-config-modal`), which fetches `GET /api/mcp-config` and shows Claude / Cursor / Muse (stdio) and HTTP (`/mcp`) tabs with a 1-click Copy button (`navigator.clipboard.writeText`). The right panel also hosts a **direct Layer Editor** (under Layer Edits): a layer `<select>` populated from the preview iframe's `fp-live` `inspect.layers` (fallback `headline`/`kicker`/`caption`/`progress_bar` until a page responds), `dx`/`dy`/`scale`/`opacity`/`hide` inputs pre-filled from `GET /api/edits`, an **Apply Edit** button (`btn-apply-edit`, `POST /api/edits`, hot-reload on the current frame), and Reset Edits resetting the inputs to defaults. The header toolbar adds **Open Folder** (`btn-open-path` / `open-path-modal`), which opens any external folder by path via `POST /api/projects/open-path` and switches the preview to it at `0.0s`. On a completely fresh workspace (zero projects, e.g. first double-click of the portable bundle) first boot auto-scaffolds the starter project instead of 404ing: `StudioRoot::ensure_initial_project` (wired into `resolve_initial_project`) creates the preferred project from `kinetic-short` when present, otherwise the first available style.
- **Native MCP Server (stdio JSON-RPC 2.0 + Streamable HTTP `POST /mcp`)** so any MCP client (Gemini, Claude Desktop, Cursor, local Ollama, or a plain web MCP client) can author scenes, read style rules, inspect live rendered frames as MCP image blocks, pull 3x3 contact sheets, apply non-destructive layer edits (`data/fp-edits.json`), synthesize zero-API-key voiceovers — local **Qwen3-TTS (`Aiden`) neural voice** with faster-whisper word alignment when `.venv-tts` is installed, transparent Windows SAPI fallback otherwise (`voice_generate`, `backend: auto|qwen3|sapi`) — mix audio stems (including built-in `@sfx/` starter sounds), import media assets (`asset_import` / `asset_list`), render, and run QA. One shared dispatcher (`handle_mcp_request` in `fp-mcp`, injected into `fp-studio` as an `McpHandlerFn`) backs both transports against the same live Studio state and warm CDP pool; `serve` speaks stdio and HTTP simultaneously on `http://127.0.0.1:4173/mcp`, and `preview` serves `POST /mcp` plus `/api/render` and `/api/qa` too. `OPTIONS /mcp` answers CORS preflight for browser clients.
- **Warm Headless Chrome/Brave CDP Engine** for fast frame captures, 3x3 timestamp-labelled contact sheets (dark pill with a crisp 1px slate border + built-in 5x7 bitmap text, e.g. `01.50s`, on every tile), and zero-disk frame streaming directly into `ffmpeg` through a **bounded pipelined writer** (CDP captures frame N+1 while FFmpeg encodes frame N) with **fast deterministic seeks** (`seek_for_render`: single-RAF when the page exposes `window.__fpSeek`, double-RAF fallback otherwise). Encoding is `h264_nvenc` GPU hardware with automatic `libx264` fallback — the encoder actually used is recorded in `RenderReport` — plus optional AAC audio muxing from `ProjectMeta.audio_file` or auto-detected `audio/mix.wav` / `audio/mix.mp3` (`-c:a aac -b:a 192k -shortest`). `capture_format: "jpeg"` (CDP JPEG q92 → FFmpeg `mjpeg`) renders fast drafts; `"png"` stays the lossless default. Setting `FP_FORCE_NVENC_FAIL=1` forces the NVENC attempt to fail immediately so the fallback path is testable on GPU machines. **Multi-tab parallel capture** (`workers`, default 3, clamped 1..=4; `studio_render` arg, `POST /api/render` body, and `render --workers <N>` CLI flag): when there are at least `workers*2` frames, each worker opens its own browser context (its own window, so its tab stays active) inside the single warm Chromium process — plain extra tabs in the main window are backgrounded by Chrome and their screenshots stall — connects over its own direct page WebSocket (`ws://127.0.0.1:<port>/devtools/page/<targetId>`), and captures round-robin frame indices that are reassembled strictly in `0..total_frames` order before encoding. Helper contexts are disposed afterwards, leaving the main warm tab for `preview_seek`. `RenderReport.workers` records the effective count. Live progress (`(done,total)` every ~10 frames and at 100%) is broadcast as WS `render_progress` events and shown in the Studio progress bar.
- **Multi-style projects** — `kinetic-short` (kinetic typography), `story-card` (editorial paper-grain card with word-synced captions from `data/words.json` and deterministic camera push-ins), `diorama-3d` (zero-CDN Canvas-2D 3D perspective diorama: a real `eye`/`target`/`fov` camera orbits and pushes in over a floating multi-tier plinth with rising comparison pillars and tilted floating screens, comic-ink outlines, and word-synced captions), and `docu-broll` (documentary B-Roll Short: real imported media plates from `data/manifest.json` with deterministic Ken Burns zoom/pan inside a comic-ink viewport frame, film grain, lower-third vignette, bold split-hook headline bar, word-synced captions, and a rich editorial placeholder plate until plates are imported via `asset_import`), with demo projects `demo-short`, `story-demo`, `voice-demo`, `diorama-demo`, and `docu-demo` switchable live from the Studio top bar or over MCP.
- **Native Rust Media QA (`fp-qa`)** checking stream metadata, black frames, frozen segments, and EBU R128 loudness / true-peak clipping.

Path hygiene: every path serialized into `project.json`, `qa/report.json`, or MCP/API JSON goes through `fp_core::clean_path_string` (Windows `\\?\` verbatim / `\\?\UNC\` prefixes stripped), and unknown fields in a hand-written `project.json` survive every rewrite (`ProjectMeta.extra`, `#[serde(flatten)]`).

## Workspace Layout

```text
<STUDIO_ROOT>\
├── Cargo.toml                  # Rust workspace
├── SCOPE.md                    # Architecture & MCP tool spec
├── crates/
│   ├── fp-core/                # Project model, styles, safe workspace I/O, fp-edits & annotations
│   ├── fp-studio/              # Single-port HTTP + WS live preview server, file watcher, Liquid Glass Studio UI
│   ├── fp-render/              # Warm Chrome/Brave CDP frame grabber, 3x3 contact sheets, NVENC FFmpeg pipe, Qwen3-TTS+SAPI voice dispatch (voice.rs)
│   ├── fp-qa/                  # Parallel FFprobe/FFmpeg QA audit (black/freeze/LUFS/peak)
│   └── fp-mcp/                 # fxckstudio CLI + stdio MCP server (21 tools)
├── styles/
│   ├── kinetic-short/          # Kinetic typography Short (kit.json, SKILL.md, template)
│   ├── story-card/             # Editorial Story Card (paper-grain card, word captions, push-ins)
│   ├── diorama-3d/             # 3D Isometric Diorama (Canvas-2D perspective camera, zero CDN)
│   └── docu-broll/             # Documentary B-Roll Short (imported plates, Ken Burns, manifest.json)
├── scripts/
│   ├── verify_mcp.py           # End-to-end MCP/HTTP/WS/render/QA verification (21 tools, 4 styles, live WS probe, Qwen3 showcase + docu-demo pipelines)
│   ├── verify_ui.py            # Headless Chrome UI click-through audit (raw CDP, stdlib only)
│   ├── build_release.ps1       # Portable dist\FxckStudio\ + .zip packager (test + release + 0 warnings + clean-room cold-boot smoke test)
│   ├── generate_story_demo_audio.py  # Deterministic story-demo stem generator (stdlib WAV)
│   └── generate_starter_sfx.py       # Built-in starter SFX generator (stdlib WAV -> assets\sfx\)
├── assets/
│   └── sfx/                    # Built-in starter SFX pack (whoosh, impact, pop, riser, ding, tick; 48 kHz stereo WAV)
├── tools/
│   └── tts/
│       └── qwen3_tts.py        # Qwen3-TTS warm daemon + one-shot CLI worker (runs in .venv-tts)
├── .venv-tts/                  # Local GPU Python env (NOT bundled in the portable zip)
├── dist/
│   ├── FxckStudio/             # Portable bundle (fxckstudio.exe, styles\, assets\sfx\, tools\tts\, SCOPE.md, MCP-DEMO-GUIDE.md, start-fxckstudio.cmd)
│   └── FxckStudio.zip          # The same portable bundle as a zip (Compress-Archive)
└── projects/
    ├── demo-short/             # Ready-to-scrub 9:16 kinetic demo (+ audio/mix.wav, qa/, out/)
    ├── story-demo/             # Editorial demo (audio/stems/*.wav, audio/mix.wav via audio_mix, qa/, out/)
    ├── voice-demo/             # Zero-API-key voice pipeline demo (SAPI audio/voice.wav + data/words.json, ducked audio/mix.wav, qa/, out/)
    ├── diorama-demo/           # 3D diorama demo (created via POST /api/projects/create from diorama-3d; voice + mix + render + qa/)
    ├── docu-demo/              # Documentary B-Roll demo (created via POST /api/projects/create from docu-broll; imported plates + voice + mix + render + qa/)
    └── fxckstudio-showcase/    # v1.0 showcase: Qwen3-TTS Aiden voice + @sfx mix + NVENC render + QA PASS
```

## Local Qwen3-TTS (`Aiden`) Neural Voice (optional GPU env, `.venv-tts`)

100% local, zero API keys. The portable zip works anywhere via SAPI; install the GPU env once on a CUDA PC for the neural voice:

```powershell
$env:UV_CACHE_DIR = "<STUDIO_ROOT>\.cache\uv"
$env:HF_HOME = "<STUDIO_ROOT>\.cache\hf"
uv venv --python 3.12 "<STUDIO_ROOT>\.venv-tts"
uv pip install --python ".venv-tts\Scripts\python.exe" --index-url https://download.pytorch.org/whl/cu124 torch==2.5.1 torchaudio==2.5.1
uv pip install --python ".venv-tts\Scripts\python.exe" qwen-tts soundfile numpy faster-whisper
```

`tools/tts/qwen3_tts.py` forces `HF_HOME=<root>/.cache/hf` unless already set and pins `HF_HUB_CACHE` (which takes precedence over `HF_HOME`) to `<root>/.cache/hf/hub` while popping any inherited `TRANSFORMERS_CACHE` (deprecated in transformers v5), lazily loads `Qwen/Qwen3-TTS-12Hz-1.7B-CustomVoice` (`bf16` on CUDA — verified: `fp16` deterministically triggers a CUDA device-side assert in the code-predictor sampler on Turing-class CUDA GPUs / torch 2.5.1+cu124, while `bf16` generates cleanly; clean fallback to `Qwen/Qwen3-TTS-12Hz-0.6B-CustomVoice` on load failure; override with `FXCK_QWEN_MODEL`) plus faster-whisper `small`, and supports both a one-shot CLI (`--text/--speaker/--language/--instruct/--out/--words`) and a warm HTTP daemon (`--serve-port 0`, prints `QWEN3_TTS_READY http://127.0.0.1:<port>`, `GET /health`, `POST /synthesize`). Rust `QwenTtsPool` (fp-render `voice.rs`) spawns the daemon lazily on the first `qwen3` request and keeps the model hot in VRAM across calls. Synthesis -> 48 kHz stereo `pcm_s16le` WAV (ffmpeg) -> faster-whisper word timestamps (`word_timestamps=True`, `vad_filter=False`) -> lookahead alignment back onto the exact script words, so `data/words.json` keeps input spelling/punctuation with timings from the real spoken audio. Built-in starter SFX (regenerate anytime, stdlib-only): `python scripts/generate_starter_sfx.py` writes `whoosh.wav` (0.45 s), `impact.wav` (0.55 s), `pop.wav` (0.18 s), `riser.wav` (1.20 s), `ding.wav` (0.65 s), and `tick.wav` (0.12 s) into `assets/sfx/`; reference them from `audio_mix` as `@sfx/<name>.wav`.

## MCP Tool Contract (v1 — Reference Spec)

| Tool | Inputs | Output |
| :--- | :--- | :--- |
| `studio_list_styles` | none | JSON array of available styles (`id`, `name`, `blurb`, `steps`) |
| `studio_list_projects` | none | JSON array of workspace projects + active project |
| `studio_open_project` | `project` (name or path) | Active project metadata, step checklist, and live preview URL |
| `studio_create_project` | `name`, `style_id` | Creates project from style template and switches active project |
| `studio_get_step_guide` | `project?` | Returns style `SKILL.md`, `kit.json` steps, and current checklist |
| `studio_update_step` | `step_id`, `status` (`pending` \| `in_progress` \| `done`), `project?` | Persists the step status in `project.json` and broadcasts a live WebSocket `step_update` refresh |
| `project_tree` | `rel_path?` | File list and byte sizes inside active project |
| `project_read` | `rel_path`, `start_line?`, `end_line?` | Line-numbered file content |
| `project_write` | `rel_path`, `content` | Writes file and broadcasts hot-reload to live preview |
| `project_patch` | `rel_path`, `old_text`, `new_text` | Exact snippet replacement + live preview hot-reload |
| `preview_seek` | `time_s` or `shot_id`, `width?`, `capture?` | Syncs scrubber + returns **MCP PNG/JPEG image block** & scene state |
| `preview_contact_sheet` | `timestamps[]?`, `cols?`, `rows?`, `width?` | Captures keyframes via CDP and returns a **single stitched grid MCP image** |
| `preview_inspect_scene` | `time_s?` | Queries live page (`shots`, `survey`, `edits`, `annotations`) |
| `preview_get_annotations` | `clear?` | Returns user Circle-to-Edit notes (`time_s`, `x`, `y`, `radius`, `note`) |
| `preview_apply_edit` | `layer_id`, `dx?`, `dy?`, `scale?`, `opacity?`, `hide?`, `colors?` | Updates `data/fp-edits.json` and hot-reloads preview |
| `studio_render` | `out_file?`, `fps?`, `width?`, `height?`, `encoder?`, `capture_format?` (`png` default \| `jpeg`), `workers?` (default `3`, 1..=4) | Renders project via CDP -> FFmpeg (`h264_nvenc` with automatic `libx264` fallback; optional project audio muxed as AAC). `jpeg` = CDP JPEG q92 → `mjpeg` fast draft; report records the actual `encoder`, `capture_format`, and effective `workers`. Progress broadcasts WS `render_progress` |
| `studio_qa_audit` | `video_path?` | Runs native FFprobe/FFmpeg QA (black frames, freezes, LUFS, true peak) and saves `qa/report.json`; broadcasts a live `qa_update` WS event (no preview reload) |
| `audio_mix` | `voice_file?`, `music_file?`, `sfx?` (`[{file, at_s, gain_db}]`; `file` may be a project-relative path or a built-in library ref `@sfx/whoosh.wav` / `@sfx/impact.wav` resolved safely inside `<root>/assets/sfx/` via `safe_join`), `music_gain_db?` (default `-14` with voice, `-6` music-only), `duck_music?` (default `true`), `target_lufs?` (default `-15`), `out_file?` (default `audio/mix.wav`) | Mixes stems via FFmpeg `filter_complex` + `sidechaincompress` ducking (when voice+music) + SFX `adelay`, loudness-normalized with **two-pass EBU R128 `loudnorm`** (pass 1 measures with `print_format=json`, pass 2 applies `linear=true` with the measured values; silence/parse failure falls back to single-pass) → 48 kHz stereo PCM WAV. Report includes `measured_lufs` (pass-1 `input_i`) and `two_pass`. Updates `project.json` `audio_file` and broadcasts a Studio `audio_update` event |

| `voice_generate` | `text`, `backend?` (`auto` default \| `qwen3` \| `sapi`), `speaker?`/`voice_name?` (Qwen3 speaker, default `Aiden`; SAPI voice substring), `language?` (default `English`), `instruct?` (Qwen3 delivery direction), `rate?` (`-5..=5`, SAPI only), `out_file?` (default `audio/voice.wav`), `words_file?` (default `data/words.json`), `update_duration?` (default `false`) | Zero-API-key narration -> 48 kHz stereo `pcm_s16le` WAV + exact script-faithful word timings `[{word, start, end}]` measured by faster-whisper (Qwen3) or `SpeakProgress` events (SAPI). `backend: auto` uses local Qwen3-TTS when `<root>/.venv-tts/Scripts/python.exe` + `tools/tts/qwen3_tts.py` exist, else transparently falls back to Windows SAPI (portable-zip safe). Qwen3 runs in a warm VRAM daemon (`QwenTtsPool`, lazy spawn, auto-recover, clean `Drop`) so repeat calls are fast. Report: `output_path`, `words_path`, `duration_s`, `word_count`, `voice_used` (`Aiden (Qwen3-TTS)` / SAPI voice), `backend` (`qwen3-tts` \| `windows-sapi`), `model_id`, `device`, `elapsed_ms` |
| `asset_list` | none | Active project's `assets/` files (`path`, `size`, `ext`) plus the shared studio library under `<root>/assets/` as `@sfx/...` / `@music/...` refs with sizes and WAV durations |
| `asset_import` | `dest_rel` (required; inside project `assets/`, allow-listed extensions `png,jpg,jpeg,webp,svg,mp4,webm,wav,mp3,ogg,glb,gltf,ttf,otf,woff,woff2`), plus `source_path` XOR `base64_data` | Copies/writes the file safely via `safe_join`, probes metadata (bytes + ffprobe duration/dimensions for audio/video), broadcasts Studio activity. Returns `{asset_path, preview_url, bytes, media}` |
21 MCP tools total (table above, including `studio_update_step`, `audio_mix`, `voice_generate`, `asset_list`, and `asset_import`).

## Client Configuration CLI (`fxckstudio config`)

```powershell
fxckstudio.exe config --client claude [--project demo-short] [--port 4173]   # also: cursor, muse
fxckstudio.exe config --client http  [--port 4173]
```

Resolves the current executable path (via `clean_path_string`) and the detected `--root`, then prints copy-paste-ready JSON for Claude Desktop / Cursor / Muse (`{"mcpServers": {"fxckstudio": {"command": ..., "args": ["--root", ..., "serve", "--project", ..., "--port", ...]}}}`) or the Streamable HTTP endpoint details (`http://127.0.0.1:<port>/mcp` plus the Studio URL and the start command) for `--client http`.

## Portable Release Bundle (`scripts/build_release.ps1`)

Runs `cargo test` + `cargo build --release`, verifies 0 warnings, and assembles `dist\FxckStudio\` containing `fxckstudio.exe`, `styles\` (all 4 styles), `assets\sfx\` (all 6 built-in starter SFX WAVs), `tools\tts\qwen3_tts.py` (Qwen3-TTS worker script), `SCOPE.md`, `MCP-DEMO-GUIDE.md`, and `start-fxckstudio.cmd` (double-click launcher: `fxckstudio.exe preview --project demo-short --port 4173 --open`). It then packages the same folder as `dist\FxckStudio.zip` (`Compress-Archive -Force`), prints both the folder size and the `.zip` size in MB (and the bundled exe SHA-256), and confirms `dist\FxckStudio\fxckstudio.exe --version` runs cleanly. Finally it runs a **clean-room portable cold-boot smoke test**: the bundle contents are copied to a fresh `.cache\fxckstudio-portable-smoke-<pid>` directory inside the workspace (verified to have no `projects\` and no `.venv-tts\` yet), `fxckstudio.exe preview --project demo-short --port 0` is started there, the bound `http://127.0.0.1:<port>/` URL is parsed from stderr, and the test asserts `GET /` is 200 containing `FxckStudio`, `GET /project/index.html` is 200 (first-boot auto-scaffold created `projects\demo-short` - no 404), `GET /api/projects` is 200 listing `demo-short`, `GET /api/styles` is 200 listing all **4 styles**, `POST /mcp` (`initialize` with `serverInfo.name = fxckstudio` + `tools/list`) is 200 with all **21 tools**, and `voice_generate` with `backend: auto` cleanly falls back to `windows-sapi` (no `.venv-tts` bundled); the temp server is stopped and the temp directory deleted in a `finally` block. Machine prerequisites stay the same: FFmpeg/FFprobe on PATH, Chrome/Brave/Edge for CDP rendering, the built-in Windows SAPI voices - and, only for the neural voice, the optional local `.venv-tts` GPU environment below. No API keys anywhere.

## Studio HTTP API (single port, alongside WebSocket at `/ws`)

| Endpoint | Description |
| :--- | :--- |
| `GET /api/state` | Active project metadata (with the resolved `audio_file` filled in when auto-detected) + preview URL + `edits_layer_count` (active `data/fp-edits.json` layers, shown next to Reset Edits) + `audio_mtime_ms` (resolved audio file mtime in ms, or `null`; the Studio UI loads `/project/<audio>?v=<audio_mtime_ms>` so a re-mixed `audio/mix.wav` never plays stale) |
| `POST /mcp` (+ `OPTIONS /mcp`) | Streamable HTTP MCP endpoint (JSON-RPC 2.0: `initialize`, `ping`, `tools/list`, `tools/call` for all 21 tools) on the Studio port, e.g. `http://127.0.0.1:4173/mcp`; same dispatcher/state/CDP pool as stdio. `OPTIONS` answers CORS preflight (`Access-Control-Allow-Origin: *`) |
| `POST /api/render` | `{capture_format?, width?, height?, fps?, encoder?, workers?, out_file?}` renders the active project via the warm CDP pool (default `out/<project>.mp4`), broadcasting WS `render_progress`; returns the `RenderReport` JSON. Backs the header **Render MP4** button |
| `POST /api/qa` | `{video_path?}` runs the native `fp-qa` audit (default `out/<project>.mp4`), saves `qa/report.json`, broadcasts `qa_update`, and returns the QA report JSON. Backs the header **Run QA** button |
| `GET /api/projects` | All workspace projects + active project (feeds the top-bar Project Switcher `<select>`) |
| `GET /api/styles` | `{ "styles": [...] }` from `list_styles()` — every installed style pack (`kinetic-short`, `story-card`, `diorama-3d`, `docu-broll`); feeds the **+ New** modal style picker |
| `POST /api/projects/create` | `{ "name": "...", "style_id": "..." }` creates the project from the style template, switches the active project (WS `switched project` reload at `0.0s`), broadcasts activity, and returns `{created, preview_url}`; duplicate name → `409`, invalid name / unknown style → `400` (JSON errors). Backs the header **+ New** button |
| `GET /api/mcp-config` | Ready-to-paste `{claude, cursor, muse, http}` configs for this exact exe + workspace root (clean paths, no `\\?\` verbatim prefixes); stdio clients get `mcpServers.fxckstudio` (`command` + `--root … serve --project … --port …`), `http` carries `endpoint: http://127.0.0.1:<port>/mcp` and `studio_url: http://127.0.0.1:<port>/`. Backs the header **MCP Config** button |
| `POST /api/switch` | `{ "project": "..." }` switches the active project and broadcasts a reload |
| `GET /api/edits` | Current `data/fp-edits.json` (`{"colors":{...},"layers":{...}}`) for the active project; pre-fills the right-panel Layer Editor |
| `POST /api/edits` | `{ "layer_id": "...", "dx"?, "dy"?, "scale"?, "opacity"?, "hide"?, "colors"? }` — same semantics as `preview_apply_edit`; updates `data/fp-edits.json`, broadcasts reload (`data/fp-edits.json`) + activity, returns `{ "updated_layer", "edits", "edits_layer_count" }` (`400` JSON error when `layer_id` is missing/empty). Backs the Layer Editor **Apply Edit** button |
| `POST /api/edits/reset` | Clears `data/fp-edits.json` to `{"colors":{},"layers":{}}`, broadcasts reload + activity; backs the right-panel Reset Edits button |
| `POST /api/projects/open-path` | `{ "path": "..." }` opens any external project folder: empty path → `400`, non-directory → `404` (JSON errors); on success switches the active project (WS `switched project` reload at `0.0s`), broadcasts activity, returns `{ "opened", "project", "preview_url" }`. Backs the header **Open Folder** button |
| `GET /api/qa` | Latest saved `qa/report.json` for the active project (404 until the first audit); drives the header QA PASS/FAIL pill (also refreshed live by `qa_update` WS events) |
| `GET/POST /api/annotations` | Circle-to-Edit annotations |
| `GET /project/*` | Nested project assets with `Access-Control-Allow-Origin: *` and MIME types incl. `.wasm`, `.glb`, `.gltf`, `.otf`, `.woff`/`.woff2`, `.webm` (external HyperFrames/3D projects opened via `studio_open_project` load seamlessly) |

## Quick Commands

```powershell
# Launch live preview studio UI (open http://127.0.0.1:4173); preview also
# serves POST /mcp, POST /api/render and POST /api/qa. --open launches the browser.
.\target\release\fxckstudio.exe preview --project demo-short --port 4173 --open

# Run MCP server on stdio + Streamable HTTP (http://127.0.0.1:4173/mcp) +
# embedded live preview on port 4173 (--open launches the browser too)
.\target\release\fxckstudio.exe serve --project demo-short --port 4173 --open

# Render a project directly with GPU NVENC (add --capture-format jpeg for a
# fast draft, --workers 3 for parallel multi-tab capture, the default)
.\target\release\fxckstudio.exe render --project demo-short --out output.mp4 --workers 3

# Force-test the NVENC -> libx264 fallback (NVENC attempt fails instantly, retries on CPU)
$env:FP_FORCE_NVENC_FAIL = "1"
.\target\release\fxckstudio.exe render --project demo-short --out output.mp4
Remove-Item Env:FP_FORCE_NVENC_FAIL

# Run native QA audit on any MP4
.\target\release\fxckstudio.exe qa output.mp4

# Print MCP client config JSON (claude|cursor|muse) or HTTP endpoint details
.\target\release\fxckstudio.exe config --client claude
.\target\release\fxckstudio.exe config --client http --port 4173

# Build + package the portable dist\FxckStudio\ bundle + dist\FxckStudio.zip
# (0 warnings, folder/zip sizes printed, clean-room cold-boot smoke test)
powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1

# Full end-to-end verification (spawns the release binary on port 0;
# live WS probe + voice-demo (SAPI), fxckstudio-showcase and docu-demo
# (Qwen3-TTS Aiden) pipelines)
python scripts\verify_mcp.py

# Headless Chrome UI click-through audit (raw CDP, stdlib only;
# spawns preview on port 0, clicks every Studio control, 0 JS errors)
python scripts\verify_ui.py
```
