<div align="center">

# FxckStudio v2.0

**Local, zero-API-key Rust video studio for YouTube Shorts (9:16) & Carousels (4:5) — driven by MCP, OpenAI `/v1`, or live human direction.**

[![Rust](https://img.shields.io/badge/Rust-2021%20Edition-orange?logo=rust&logoColor=white)](Cargo.toml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![MCP Tools](https://img.shields.io/badge/MCP-32%20Tools%20%2B%20Prompts%2FResources-6366f1)](#connecting-via-mcp-32-tools)
[![OpenAI API](https://img.shields.io/badge/OpenAI%20API-%2Fv1%20Chat%20%2B%20SSE%20%2B%20Tools-10b981)](#connecting-via-openai-compatible-v1-api)
[![Style Packs](https://img.shields.io/badge/Style%20Packs-48%20Clean--Room-f59e0b)](#style-packs--creative-engine)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20(WebView2%20%2B%20NVENC)-0ea5e9)](#human-setup-guide)

[Architecture](#architecture) • [Key Features](#key-features) • [Human Setup](#human-setup-guide) • [AI Agent Setup](#ai-agent-setup--connection-guide) • [CLI & Verification](#cli-reference) • [AGENTS.md](AGENTS.md)

</div>

---

**FxckStudio v2.0** compiles to a single native Rust binary (`fxckstudio.exe`) that turns a single idea into a publishable **1080×1920 @ 30 fps YouTube Short** or **1080×1350 carousel deck** entirely on your local machine.

It combines an **MCP server (32 tools)**, an **OpenAI-compatible `/v1` API**, an **8-provider LLM/CLI orchestrator**, a **live Studio Web UI / native WebView2 desktop app**, and a **deterministic CDP → FFmpeg render & QA pipeline** — so AI operators (Claude, Codex, OpenCode, Antigravity, Cursor, Muse, or any OpenAI SDK) can handle scripting, neural voice, visuals, audio mastering, rendering, and QA while a human director scrubs, circles annotations, and tweaks layers live.

> **AI Agents & Coding Assistants:** Read **[AGENTS.md](AGENTS.md)** for the complete machine-oriented connection, provider matrix, autonomous vs. granular tool workflows, and headless verification protocol.

---

## Architecture

```mermaid
flowchart TB
    subgraph Clients["Human & AI Operators"]
        UI["Native Desktop App (tao + wry WebView2)<br/>& Browser Studio UI (http://127.0.0.1:4173)"]
        MCPClients["MCP Clients (stdio / HTTP)<br/>Claude • Codex • OpenCode • Antigravity • Cursor • Muse"]
        OpenAIClients["OpenAI SDK / Compatible Clients<br/>GET /v1/models • POST /v1/chat/completions"]
    end

    subgraph Binary["fxckstudio.exe (Single Rust Binary)"]
        Studio["fp-studio<br/>HTTP/WS Server • /api/* • /v1/* • Studio UI<br/>8-Provider Adapter • Autonomous Multi-Turn Agent"]
        MCP["fp-mcp<br/>CLI (serve / preview / render / qa / config)<br/>32 MCP Tools • 6 Prompts • Memory Resources"]
        Core["fp-core<br/>48 Style Packs • Path Safety • Circle Annotations<br/>Layer Edits • Persistent Memory • Windows Job Object"]
        Render["fp-render<br/>Warm Headless Chromium CDP Pool (workers: 3)<br/>Piped FFmpeg (h264_nvenc / libx264)<br/>Qwen3-TTS CUDA Daemon / Windows SAPI • -15 LUFS Mix"]
        QA["fp-qa<br/>Native FFprobe / FFmpeg QA Gate<br/>Dims • FPS • Black/Freeze Spans • LUFS • True Peak"]
    end

    UI <-->|HTTP / WebSocket| Studio
    OpenAIClients <-->|JSON / SSE Stream| Studio
    MCPClients <-->|JSON-RPC 2.0 stdio / HTTP| MCP

    Studio <--> MCP
    Studio --> Core
    MCP --> Core
    MCP --> Render
    MCP --> QA
    Render --> Core
```

### Workspace Crates

| Crate | Responsibilities |
|---|---|
| `crates/fp-core` | Project & 48-style filesystem engine, strict path confinement, Circle-to-Edit annotations, layer edits (`data/fp-edits.json`), persistent AI memory (`memory/rules.json`), Windows Job Object lifecycle |
| `crates/fp-render` | Warm headless Chrome/Brave/Edge CDP pool (instant seeks, 3×3 contact sheets, parallel frame capture), zero-temp-file FFmpeg pipe (`h264_nvenc` / `libx264`), Qwen3-TTS warm VRAM daemon + Windows SAPI fallback, two-pass EBU R128 `-15 LUFS` audio mixer |
| `crates/fp-studio` | Live Studio HTTP/WS server (`/`, `/api/*`, `/v1/*`, `POST /mcp`), 8-provider LLM/CLI adapter (`providers.rs`), OpenAI-compatible `/v1` API (`openai_api.rs`), autonomous multi-turn agent (`agent.rs`), monochrome multi-page Studio UI (`studio_ui.html`) |
| `crates/fp-qa` | Native FFprobe/FFmpeg quality gate checking resolution, frame rate, duration, black/freeze spans, integrated LUFS, and true peak |
| `crates/fp-mcp` | `fxckstudio.exe` entrypoint: CLI (`serve`, `preview`, `render`, `qa`, `config`), native `tao` + `wry` WebView2 desktop window, 32-tool MCP dispatcher + Prompts & Resources |

---

## Key Features

### Style Packs & Creative Engine
- **48 Clean-Room Style Packs (`styles/`):**
  - **30 Faceless Short Packs:** 4 hand-crafted flagships (`kinetic-short`, `story-card`, `diorama-3d`, `docu-broll`) + 26 deterministic engine-driven styles (`styles/_engine/runtime.js` + `style.json`).
  - **12 Carousel Decks:** 1080×1350 multi-slide decks with PNG export (`POST /api/carousel/export`).
  - **6 AI Editor Packs:** Caption and framing overlays for talking-head / B-roll edits.
- **Style Cloner:** `POST /api/styles/clone` or MCP `style_clone_from_video` analyzes 1–5 reference MP4s via FFprobe, FFmpeg scene-cut detection (`gt(scene,0.32)`), and palette sampling to scaffold a reusable `styles/custom-<slug>/` pack.
- **Two Studio Modes:**
  - *AI-Only MCP Mode (default):* Clean stage focused on Circle-to-Edit annotations and style picking.
  - *Pro Direct-API Mode:* Unlocks the live layer inspector, timeline, carousel exporter, and in-app autonomous multi-provider agent runner.

### Deterministic Render, Voice & Zero-Leakage Guarantees
- **Zero-Temp-File Rendering:** Warm Chromium pages seek deterministically (`window.__fpSeek` / `hf-parent` postMessage) and stream screenshots over CDP directly into FFmpeg (`h264_nvenc` with automatic `libx264` fallback; parallel `workers: 3`).
- **Local Neural Voice + Word Timestamps:** Optional local Qwen3-TTS (`Aiden`, 1.7B CustomVoice on CUDA) + `faster-whisper` word alignment (`data/words.json`). Without `.venv-tts`, `backend: "auto"` falls back transparently to Windows SAPI.
- **Broadcast-Ready Audio Mix:** Voice + ducked background music + built-in `@sfx/*` hits (`whoosh`, `impact`, `pop`, `riser`, `ding`, `tick`) mastered with two-pass EBU R128 loudnorm to **−15 LUFS**.
- **Zero-Leakage Hardening:** Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), explicit CDP/daemon shutdown with `Drop` backstops, Qwen parent-PID watchdog (~2 s), and flat VRAM per synthesis call (`torch.inference_mode()` + CUDA cache release).

---

## Supported AI Providers (8-Provider Engine)

Inspect live provider readiness at any time via `GET /api/providers`, MCP `studio_provider_status`, or the live pills in the Studio UI.

| Provider | ID | Transports | API Key Env Vars | Local CLI Binary |
|---|---|---|---|---|
| **OpenAI Codex** | `codex` | `auto`, `api`, `cli` | `CODEX_API_KEY`, `OPENAI_API_KEY` | `codex` |
| **Anthropic Claude** | `claude` | `auto`, `api`, `cli` | `ANTHROPIC_API_KEY`, `CLAUDE_API_KEY` | `claude` |
| **OpenCode** | `opencode` | `auto`, `api`, `cli` | `OPENCODE_API_KEY`, `OPENAI_API_KEY` | `opencode` |
| **Antigravity** | `antigravity` | `auto`, `api`, `cli` | `ANTIGRAVITY_API_KEY`, `AGY_API_KEY` | `agy` |
| **OpenAI** | `openai` | `api` | `OPENAI_API_KEY` | — |
| **OpenAI-Compatible** | `openai-compatible` | `api` | `OPENAI_API_KEY` (+ custom `base_url`) | — |
| **Google Gemini** | `gemini` | `api` | `GEMINI_API_KEY`, `GOOGLE_API_KEY` | — |
| **Local Ollama** | `ollama` | `api` (local HTTP) | None (`http://127.0.0.1:11434`) | — |

---

## Human Setup Guide

### 1. Prerequisites (Windows 10/11)

1. **Rust Toolchain (stable):**
   ```powershell
   winget install Rustlang.Rustup
   # Restart terminal, then verify:
   rustc --version
   cargo --version
   ```
2. **FFmpeg & FFprobe on `PATH`:**
   ```powershell
   winget install Gyan.FFmpeg
   ffmpeg -version
   ffprobe -version
   ```
3. **Chromium-based browser:** Chrome, Brave, or Edge (preinstalled on Windows 11). To override auto-detection, set `FP_BROWSER_PATH`.
4. **Optional — Python 3.12 + `uv` + NVIDIA CUDA GPU:** Required only for local Qwen3-TTS neural voice synthesis and running Python verification scripts:
   ```powershell
   winget install astral-sh.uv
   python --version
   ```

### 2. Clone, Build & Test

```powershell
git clone <your-repo-url> fxckstudio
cd fxckstudio

# Run the full Rust unit test suite (70 tests, 0 warnings)
cargo test --quiet

# Build the optimized release binary -> target\release\fxckstudio.exe
cargo build --release
```

### 3. Optional: Local Neural Voice Setup (Qwen3-TTS `Aiden`)

Skip this step if you want zero-dependency Windows SAPI fallback (`voice_generate` with `backend: "auto"` works out of the box).

On a CUDA-capable Windows PC, install the workspace-contained Python environment (all caches stay inside `.cache/`):

```powershell
$root = (Get-Location).Path
$env:UV_CACHE_DIR = "$root\.cache\uv"
$env:HF_HOME = "$root\.cache\hf"
$env:HF_HUB_CACHE = "$root\.cache\hf\hub"

uv venv --python 3.12 "$root\.venv-tts"
uv pip install --python ".venv-tts\Scripts\python.exe" --index-url https://download.pytorch.org/whl/cu124 torch==2.5.1 torchaudio==2.5.1
uv pip install --python ".venv-tts\Scripts\python.exe" qwen-tts soundfile numpy faster-whisper
```

### 4. Environment & Provider Configuration (Optional)

Copy `.env.example` to `.env` (gitignored) to supply optional cloud API keys via environment variables, or configure providers in the Studio UI (**Settings / Connect AI**), which stores masked keys locally in `.fxckstudio/api-config.json` (gitignored).

### 5. Launch FxckStudio

```powershell
# Launch native WebView2 desktop Studio + HTTP/WS/MCP server on port 4173
.\target\release\fxckstudio.exe preview --project demo-short --port 4173

# Open in your default browser instead of (or alongside) WebView2
.\target\release\fxckstudio.exe preview --project demo-short --port 4173 --browser

# Headless server mode (no desktop window — ideal for CI, remote hosts, or AI agents)
$env:FXCK_HEADLESS = "1"
.\target\release\fxckstudio.exe serve --project demo-short --port 4173 --headless
```

Studio Web UI: `http://127.0.0.1:4173/`

### 6. Build a Portable Release Bundle

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1
```

Runs `cargo test` + `cargo build --release`, packages `dist\FxckStudio.zip` (binary + 48 style packs + 6 skills + starter SFX + Qwen script + docs), and executes a clean-room cold-boot smoke test.

---

## AI Agent Setup & Connection Guide

> See **[AGENTS.md](AGENTS.md)** for full tool schemas, autonomous vs. granular SOPs, and engineering rules.

### 1. Auto-Generate Client Configuration

Print copy-paste-ready configuration with your exact local paths for any supported client:

```powershell
# Supported: claude | cursor | muse | codex | opencode | antigravity | openai | http
.\target\release\fxckstudio.exe config --client claude --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client codex --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client opencode --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client antigravity --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client cursor --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client muse --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client openai --project demo-short --port 4173
.\target\release\fxckstudio.exe config --client http --project demo-short --port 4173
```

For workspace-local stdio MCP, copy `.mcp.json.example` to `.mcp.json` (gitignored) and replace `<STUDIO_ROOT>` with your clone path.

### 2. Connecting via MCP (32 Tools)

- **Stdio MCP:** `fxckstudio.exe --root "<STUDIO_ROOT>" serve --project demo-short --port 4173`
- **HTTP MCP:** `POST http://127.0.0.1:4173/mcp` (JSON-RPC 2.0)
- **Prompts & Resources:** `prompts/list|get` exposes 6 skill playbooks (`skills/*/SKILL.md`); `resources/list|read` exposes `fxckstudio://skills/*` and `fxckstudio://memory/rules.json`.

| Category | Tools |
|---|---|
| **Autonomous Single-Call (4)** | `studio_produce_short`, `studio_run_agent`, `studio_fix_annotations`, `studio_provider_status` |
| **Workspace & Styles (8)** | `studio_list_styles`, `studio_list_projects`, `studio_open_project`, `studio_create_project`, `studio_start_short`, `studio_get_step_guide`, `studio_update_step`, `style_clone_from_video` |
| **Skills, Memory & Scripts (5)** | `studio_list_skills`, `studio_get_skill`, `memory_read`, `memory_add_rule`, `script_list_archetypes` |
| **Project Files (4)** | `project_tree`, `project_read`, `project_write`, `project_patch` |
| **Visual Preview & Edits (5)** | `preview_seek`, `preview_contact_sheet`, `preview_inspect_scene`, `preview_get_annotations`, `preview_apply_edit` |
| **Voice, Audio & Assets (4)** | `voice_generate`, `audio_mix`, `asset_list`, `asset_import` |
| **Render & QA (2)** | `studio_render`, `studio_qa_audit` |

### 3. Connecting via OpenAI-Compatible `/v1` API

Start the server (`fxckstudio.exe serve --headless --port 4173`) and point any OpenAI SDK or client at `http://127.0.0.1:4173/v1`:

```powershell
# List models (fxckstudio-agent + configured provider models)
curl http://127.0.0.1:4173/v1/models

# Trigger autonomous multi-turn production via chat completions (supports stream: true & tools)
curl -X POST http://127.0.0.1:4173/v1/chat/completions `
  -H "Content-Type: application/json" `
  -H "Authorization: Bearer local" `
  -d '{"model":"fxckstudio-agent","messages":[{"role":"user","content":"Create a 10-second kinetic-short explaining Rust ownership and render it."}]}'
```

---

## CLI Reference

| Command | Description |
|---|---|
| `fxckstudio.exe serve --project <name> --port 4173 [--headless]` | Run stdio MCP server + HTTP/WS Studio + `/v1` API |
| `fxckstudio.exe preview --project <name> --port 4173 [--browser]` | Launch Studio UI server (native WebView2 or browser) |
| `fxckstudio.exe render --project <name> --workers 3` | Render project directly via warm CDP → FFmpeg (`h264_nvenc` / `libx264`) |
| `fxckstudio.exe qa <path/to/video.mp4>` | Run native FFprobe/FFmpeg QA audit (dims, fps, black/freeze, LUFS) |
| `fxckstudio.exe config --client <client> --port 4173` | Print ready-to-use MCP or OpenAI client config |

---

## Development & Verification Gates

Always set `FXCK_HEADLESS=1` when running automated tests so the desktop window does not pop up:

```powershell
$env:FXCK_HEADLESS = "1"

# Rust unit tests & release build (0 warnings required)
cargo test --quiet
cargo build --release

# End-to-end headless verification suites
python -X utf8 scripts\verify_ui.py     # 64/64 UI + zero JS/console error checks
python -X utf8 scripts\verify_mcp.py    # 167/167 MCP, provider, /v1, render & QA checks
python -X utf8 scripts\verify_leaks.py  # 28/28 process, VRAM & temp-dir zero-leakage checks
```

---

## Repository Layout

```text
├── crates/               # Rust workspace: fp-core, fp-render, fp-studio, fp-qa, fp-mcp
├── styles/               # 48 style packs (30 faceless / 12 carousel / 6 ai-editor) + _engine/runtime.js
├── skills/               # 6 MCP skill playbooks (SKILL.md)
├── assets/sfx/           # 6 built-in starter SFX WAVs (@sfx/whoosh.wav, impact, pop, riser, ding, tick)
├── tools/tts/            # qwen3_tts.py (local Qwen3-TTS warm CUDA daemon + faster-whisper aligner)
├── scripts/              # Verification suites (verify_ui.py, verify_mcp.py, verify_leaks.py) & build_release.ps1
├── AGENTS.md             # Complete AI agent setup, MCP/v1 API, provider & SOP guide
├── MCP-DEMO-GUIDE.md     # 2-minute live MCP demo walkthrough
├── MUSE_HANDOFF.md       # Detailed MCP JSON cheat sheet & 8-step production SOP
├── SCOPE.md              # Clean-room architectural specification
├── .env.example          # Environment variable template
├── .mcp.json.example     # Portable stdio MCP configuration template
└── LICENSE               # MIT License
```

## License

MIT — see [LICENSE](LICENSE).
