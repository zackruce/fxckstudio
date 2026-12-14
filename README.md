<div align="center">

<img src="docs/banner.svg" alt="FxckStudio v2.0 — RickClips-Style Local Rust Video Engine" width="100%" />

<br />

[![Release v2.2.0](https://img.shields.io/badge/Release-v2.2.0-22c55e?logo=github&logoColor=white)](https://github.com/zackruce/fxckstudio/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2021%20Edition-orange?logo=rust&logoColor=white)](Cargo.toml)
[![Binary Size](https://img.shields.io/badge/Core%20Binary-~3.9%20MB-18181b?logo=rust&logoColor=orange)](Cargo.toml)
[![AI Ready](https://img.shields.io/badge/AI%20Ready-AGENTS.md%20%7C%20llms.txt-a855f7)](AGENTS.md)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![MCP Tools](https://img.shields.io/badge/MCP-32%20Tools%20%2B%20Prompts%2FResources-6366f1)](#connecting-via-mcp-32-tools)
[![OpenAI API](https://img.shields.io/badge/OpenAI%20API-%2Fv1%20Chat%20%2B%20Responses%20%2B%20TTS-10b981)](#connecting-via-openai-compatible-v1-api)
[![Style Packs](https://img.shields.io/badge/Style%20Packs-48%20Clean--Room-f59e0b)](#style-packs--creative-engine)
[![AI Providers](https://img.shields.io/badge/AI%20Providers-8%20Engines%20(API%20%2B%20CLI)-ec4899)](#supported-ai-providers-8-provider-engine)

**Built to mimic the viral, high-retention RickClips short-form style — as a lighter, faster, better-built Rust alternative to heavier AI video-agent stacks.**

[Download (v2.2.0)](#download--releases) • [Example Clips](#-example-clips-rickclips-style) • [Why FxckStudio](#-why-fxckstudio-vs-heavy-video-agent-stacks) • [Architecture](#architecture) • [Quickstart Terminal](#cli--mcp-quickstart) • [Human Setup](#human-setup-guide) • [AI Agent Setup](#ai-agent-setup--connection-guide) • [FAQ](#faq) • [AGENTS.md](AGENTS.md) • [llms.txt](llms.txt)

</div>

---

**FxckStudio v2.0** is an open-source, local, zero-API-key **YouTube Shorts & Reels video engine** written in Rust. Engineered specifically to capture the punchy pacing, kinetic typography, word-synced captions, and visual storytelling of **RickClips-style viral shorts**, it compiles to a single **~3.9 MB native Rust binary (`fxckstudio.exe`)** — replacing bloated multi-hundred-megabyte Electron, Node.js, and Python video-agent stacks with a fast, deterministic, zero-leakage local studio.

From a single idea, FxckStudio produces broadcast-ready **9:16 YouTube Shorts (1080×1920 @ 30 fps)** and **4:5 social carousels (1080×1350)** by combining:
- **32 MCP Tools** (stdio + HTTP `POST /mcp`), including 4 single-call autonomous orchestrators
- **OpenAI-Compatible `/v1` API** (`GET /v1/models`, `POST /v1/chat/completions`, `POST /v1/responses` with JSON/SSE streaming & tool calling, and `POST /v1/audio/speech` local TTS gateway)
- **8-Provider LLM & CLI Engine** (`codex`, `claude`, `opencode`, `antigravity`, `openai`, `openai-compatible`, `gemini`, `ollama`)
- **Live Studio Web UI & Native WebView2 Desktop App** (`tao` + `wry`) with Circle-to-Edit visual annotations
- **Warm Headless Chromium CDP → Piped NVENC FFmpeg Pipeline** (zero temp frame files, local Qwen3-TTS / SAPI voice, −15 LUFS EBU R128 mastering, automated QA)

> **For AI Agents & Coding Assistants:** Read **[AGENTS.md](AGENTS.md)** (and **[llms.txt](llms.txt)**) for the complete machine-oriented connection, provider matrix, autonomous workflow, and headless verification guide.

---

## 🎬 Example Clips (RickClips Style)

See the high-retention, word-synced, kinetic storytelling style FxckStudio is built to produce:

| Example Short #1 | Example Short #2 |
| :---: | :---: |
| [![RickClips Style Example 1](https://img.youtube.com/vi/gqpxnxGbss8/hqdefault.jpg)](https://www.youtube.com/shorts/gqpxnxGbss8) | [![RickClips Style Example 2](https://img.youtube.com/vi/bYMJCJzh-TA/hqdefault.jpg)](https://www.youtube.com/shorts/bYMJCJzh-TA) |
| **[▶ Watch Short #1 on YouTube](https://www.youtube.com/shorts/gqpxnxGbss8)** | **[▶ Watch Short #2 on YouTube](https://www.youtube.com/shorts/bYMJCJzh-TA)** |

<div align="center">

<img src="docs/charts/phone.svg" alt="9:16 vertical short with word-synced kinetic captions — 32 MCP tools, 8 AI providers, 48 style packs" width="100%" />

</div>

---

## ⚡ Why FxckStudio vs. Heavy Video-Agent Stacks

Heavy Electron/Node/Python video-agent frameworks often ship 400+ MB runtimes, write thousands of temporary PNG frames to disk, leak orphaned headless browsers, and lock you into a single paid cloud API. FxckStudio is engineered from the ground up in Rust to be leaner, faster, and more reliable:

<div align="center">

<img src="docs/charts/binary-size.svg" alt="Core binary footprint: FxckStudio about 3.9 MB versus 350 to 600 plus MB heavy stacks" width="100%" />

</div>

<details open>
<summary><strong>📊 Full Side-by-Side Comparison Table</strong></summary>

<br />

| Capability | **FxckStudio v2.0 (Rust)** | **Typical Heavy Video-Agent Stacks** |
|---|---|---|
| **Core Binary Footprint** | **~3.9 MB** single native Rust binary (`fxckstudio.exe`) | 350–600+ MB Electron / Node / Python runtime bundles |
| **Frame Capture & Encoding** | **Warm CDP pool (`workers: 3`) → piped `h264_nvenc` / `libx264`** (zero temp frame files on disk) | Cold browser launch per render + thousands of temp PNGs on disk |
| **API Key Requirement** | **Zero API keys required** (drive via local MCP, CLI logins, or Ollama) | Mandatory paid cloud API keys & SaaS subscriptions |
| **AI Provider Support** | **8 providers** (`codex`, `claude`, `opencode`, `antigravity`, `openai`, `openai-compatible`, `gemini`, `ollama`) + **OpenAI `/v1` API** | 1–2 hardcoded cloud providers |
| **MCP Automation** | **32 MCP tools** (4 single-call autonomous + 28 granular) + Prompts & Resources | Multi-turn tool ping-pong or no native MCP server |
| **Style Library** | **48 clean-room packs** (30 Faceless, 12 Carousel, 6 AI Editor) + **Video Style Cloner** | Handful of rigid templates |
| **Voice & Audio Mastering** | Local **Qwen3-TTS CUDA daemon** + `faster-whisper` word sync (or transparent **Windows SAPI**) + **−15 LUFS** two-pass mix | Cloud TTS fees + unnormalized audio |
| **Process & VRAM Hygiene** | **Windows Job Object** + parent-PID watchdog + flat VRAM (`verify_leaks.py` 28/28) | Orphaned Chrome/Python processes & VRAM creep |

</details>

---

## Architecture

<div align="center">

<img src="docs/architecture.svg" alt="FxckStudio Animated Architecture and Zero-Temp-File Render Pipeline" width="100%" />

</div>

<details>
<summary><strong>🗺️ Expand Interactive Mermaid Architecture & Workspace Crates</strong></summary>

<br />

```mermaid
flowchart TB
    subgraph Clients["Human & AI Operators"]
        UI["Native Desktop App (tao + wry WebView2)<br/>& Browser Studio UI (http://127.0.0.1:4173)"]
        MCPClients["MCP Clients (stdio / HTTP)<br/>Claude • Codex • OpenCode • Antigravity • Cursor • Muse"]
        OpenAIClients["OpenAI SDK / Compatible Clients<br/>/v1/models • /v1/chat/completions • /v1/responses • /v1/audio/speech"]
    end

    subgraph Binary["fxckstudio.exe (~3.9 MB Single Rust Binary)"]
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
| `crates/fp-render` | Warm headless Chrome/Brave/Edge CDP pool (instant seeks, 3×3 contact sheets, parallel frame capture), zero-temp-file FFmpeg pipe (`h264_nvenc` / `libx264`), Qwen3-TTS warm VRAM daemon + Windows SAPI fallback, two-pass EBU R128 −15 LUFS audio mixer |
| `crates/fp-studio` | Live Studio HTTP/WS server (`/`, `/api/*`, `/v1/*`, `POST /mcp`), 8-provider LLM/CLI adapter (`providers.rs`), OpenAI-compatible `/v1` API (`openai_api.rs`), autonomous multi-turn agent (`agent.rs`), monochrome multi-page Studio UI (`studio_ui.html`) |
| `crates/fp-qa` | Native FFprobe/FFmpeg quality gate checking resolution, frame rate, duration, black/freeze spans, integrated LUFS, and true peak |
| `crates/fp-mcp` | `fxckstudio.exe` entrypoint: CLI (`serve`, `preview`, `render`, `qa`, `config`), native `tao` + `wry` WebView2 desktop window, 32-tool MCP dispatcher + Prompts & Resources |

</details>

---

## CLI & MCP Quickstart

<div align="center">

<img src="docs/terminal.svg" alt="FxckStudio CLI and MCP Quickstart Terminal" width="100%" />

</div>

---

## Key Features

### Style Packs & Creative Engine

<div align="center">

<img src="docs/charts/style-packs.svg" alt="48 clean-room style packs: 30 Faceless Short, 12 Carousel, 6 AI Editor" width="100%" />

</div>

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
- **Local Neural Voice, Word Timestamps & Auto-Captions:** Optional local Qwen3-TTS (`Aiden`, 1.7B CustomVoice on CUDA) + `faster-whisper` word alignment (`data/words.json`) with automatic sibling `data/captions.srt` generation, `GET /api/captions` (`srt`/`vtt`/`json`), `POST /api/captions/export`, and Voice Lab live WPM + SRT/VTT preview/copy. Without `.venv-tts`, `backend: "auto"` falls back transparently to Windows SAPI.
- **Broadcast-Ready Audio Mix:** Voice + ducked background music + built-in `@sfx/*` hits (`whoosh`, `impact`, `pop`, `riser`, `ding`, `tick`) mastered with two-pass EBU R128 loudnorm to **−15 LUFS** (`TP=-1.5` + brickwall `alimiter=limit=0.85:level=false` true-peak ceiling).
- **Production Ledger & Studio QoL:** Persistent `.fxckstudio/runs.jsonl` run ledger (`GET/DELETE /api/runs` + Export tab Run History card), `POST /api/projects/duplicate` project cloning (skipping `out/` & `qa/`), and a `?` Keyboard Shortcuts cheat-sheet modal.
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

## Download & Releases

Grab the prebuilt Windows x64 binary directly from **[GitHub Releases (v2.2.0)](https://github.com/zackruce/fxckstudio/releases/latest)**:

- **[`fxckstudio-v2.2.0-windows-x64.zip`](https://github.com/zackruce/fxckstudio/releases/download/v2.2.0/fxckstudio-v2.2.0-windows-x64.zip)** — Prebuilt `fxckstudio.exe` (~3.9 MB single native Rust binary), `README.md`, `LICENSE`, and `.env.example`.

> **Prefer automated setup?** Give `https://github.com/zackruce/fxckstudio` to your local AI coding agent and ask it to clone and set it up on your PC (it will follow [`AGENTS.md`](AGENTS.md)).

---

## Human Setup Guide

<details open>
<summary><strong>🛠️ Prerequisites, Clone, Build & Launch (Windows 10/11)</strong></summary>

<br />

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
git clone https://github.com/zackruce/fxckstudio.git
cd fxckstudio

# Run the full Rust unit test suite (77 tests, 0 warnings)
cargo test --quiet

# Build the optimized release binary -> target\release\fxckstudio.exe
cargo build --release
```

### 3. Launch FxckStudio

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

</details>

<details>
<summary><strong>🎙️ Optional: Local Neural Voice Setup (Qwen3-TTS Aiden) & Portable Release Bundle</strong></summary>

<br />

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

### Environment & Provider Configuration (Optional)

Copy `.env.example` to `.env` (gitignored) to supply optional cloud API keys via environment variables, or configure providers in the Studio UI (**Settings / Connect AI**), which stores masked keys locally in `.fxckstudio/api-config.json` (gitignored).

### Build a Portable Release Bundle

```powershell
powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1
```

Runs `cargo test` + `cargo build --release`, packages `dist\FxckStudio.zip` (binary + 48 style packs + 6 skills + starter SFX + Qwen script + docs), and executes a clean-room cold-boot smoke test.

</details>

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

<details>
<summary><strong>🧰 Expand All 32 Built-In MCP Tools</strong></summary>

<br />

| Category | Tools |
|---|---|
| **Autonomous Single-Call (4)** | `studio_produce_short`, `studio_run_agent`, `studio_fix_annotations`, `studio_provider_status` |
| **Workspace & Styles (8)** | `studio_list_styles`, `studio_list_projects`, `studio_open_project`, `studio_create_project`, `studio_start_short`, `studio_get_step_guide`, `studio_update_step`, `style_clone_from_video` |
| **Skills, Memory & Scripts (5)** | `studio_list_skills`, `studio_get_skill`, `memory_read`, `memory_add_rule`, `script_list_archetypes` |
| **Project Files (4)** | `project_tree`, `project_read`, `project_write`, `project_patch` |
| **Visual Preview & Edits (5)** | `preview_seek`, `preview_contact_sheet`, `preview_inspect_scene`, `preview_get_annotations`, `preview_apply_edit` |
| **Voice, Audio & Assets (4)** | `voice_generate`, `audio_mix`, `asset_list`, `asset_import` |
| **Render & QA (2)** | `studio_render`, `studio_qa_audit` |

</details>

### 3. Connecting via OpenAI-Compatible `/v1` API

Start the server (`fxckstudio.exe serve --headless --port 4173`) and point any OpenAI SDK or client at `http://127.0.0.1:4173/v1`:

```powershell
# List models (fxckstudio-agent, fxckstudio-tts + configured provider models)
curl http://127.0.0.1:4173/v1/models

# Trigger autonomous multi-turn production via Chat Completions or Responses API (JSON + SSE)
curl -X POST http://127.0.0.1:4173/v1/responses `
  -H "Content-Type: application/json" `
  -H "Authorization: Bearer local" `
  -d '{"model":"fxckstudio-agent","input":"Create a 10-second kinetic-short explaining Rust ownership and render it."}'

# Local OpenAI-compatible TTS synthesis (wav, mp3, opus, flac, pcm)
curl -X POST http://127.0.0.1:4173/v1/audio/speech `
  -H "Content-Type: application/json" `
  -d '{"model":"fxckstudio-tts","voice":"alloy","input":"Welcome to FxckStudio.","response_format":"wav"}' -o speech.wav
```

---

## CLI Reference & Verification Gates

<details>
<summary><strong>⌨️ CLI Reference & Headless Verification Suites (77 Rust Tests + 266 E2E Checks)</strong></summary>

<br />

### CLI Commands

| Command | Description |
|---|---|
| `fxckstudio.exe serve --project <name> --port 4173 [--headless]` | Run stdio MCP server + HTTP/WS Studio + `/v1` API |
| `fxckstudio.exe preview --project <name> --port 4173 [--browser]` | Launch Studio UI server (native WebView2 or browser) |
| `fxckstudio.exe render --project <name> --workers 3` | Render project directly via warm CDP → FFmpeg (`h264_nvenc` / `libx264`) |
| `fxckstudio.exe qa <path/to/video.mp4>` | Run native FFprobe/FFmpeg QA audit (dims, fps, black/freeze, LUFS) |
| `fxckstudio.exe config --client <client> --port 4173` | Print ready-to-use MCP or OpenAI client config |

### Development & Verification Gates

Always set `FXCK_HEADLESS=1` when running automated tests so the desktop window does not pop up:

```powershell
$env:FXCK_HEADLESS = "1"

# Rust unit tests & release build (0 warnings required)
cargo test --quiet
cargo build --release

# End-to-end headless verification suites
python -X utf8 scripts\verify_ui.py     # 69/69 UI + zero JS/console error checks
python -X utf8 scripts\verify_mcp.py    # 169/169 MCP, provider, /v1, render & QA checks
python -X utf8 scripts\verify_leaks.py  # 28/28 process, VRAM & temp-dir zero-leakage checks
```

</details>

---

## FAQ

<details>
<summary><strong>Does FxckStudio require paid API keys or subscriptions?</strong></summary>

No. You can run 100% locally with zero API keys by connecting via MCP from Claude Code, Codex, OpenCode, Antigravity, Cursor, or Muse, or by using local Ollama. Cloud API keys are strictly optional.
</details>

<details>
<summary><strong>Do I need an NVIDIA GPU to render Shorts?</strong></summary>

No. FxckStudio uses `h264_nvenc` automatically when available and falls back cleanly to CPU `libx264`. Likewise, local Qwen3-TTS CUDA voice synthesis is optional — `voice_generate(backend="auto")` falls back to Windows SAPI out of the box.
</details>

<details>
<summary><strong>How does FxckStudio achieve the RickClips-style pacing and retention?</strong></summary>

Every style pack is driven by deterministic frame seeking (`window.__fpSeek`), word-level audio timestamps (`data/words.json`), timed `@sfx/*` hits (`whoosh`, `impact`, `pop`, `riser`, `ding`, `tick`), camera push-ins, and automated 3×3 contact-sheet + Circle-to-Edit visual QA before final render.
</details>

<details>
<summary><strong>Can I clone the visual pacing of my own reference Shorts?</strong></summary>

Yes. Use `POST /api/styles/clone` or the MCP tool `style_clone_from_video` with 1–5 reference MP4s to analyze shot pacing and color palettes and scaffold a custom reusable style pack.
</details>

---

<details>
<summary><strong>📁 Repository Layout</strong></summary>

<br />

```text
├── crates/               # Rust workspace: fp-core, fp-render, fp-studio, fp-qa, fp-mcp
├── docs/                 # Animated SVG banner, architecture, terminal & charts
├── styles/               # 48 style packs (30 faceless / 12 carousel / 6 ai-editor) + _engine/runtime.js
├── skills/               # 6 MCP skill playbooks (SKILL.md)
├── assets/sfx/           # 6 built-in starter SFX WAVs (@sfx/whoosh.wav, impact, pop, riser, ding, tick)
├── tools/tts/            # qwen3_tts.py (local Qwen3-TTS warm CUDA daemon + faster-whisper aligner)
├── scripts/              # Verification suites (verify_ui.py, verify_mcp.py, verify_leaks.py) & build_release.ps1
├── AGENTS.md             # Complete AI agent setup, MCP/v1 API, provider & SOP guide
├── llms.txt              # Machine-readable project summary for AI search engines
├── MCP-DEMO-GUIDE.md     # 2-minute live MCP demo walkthrough
├── MUSE_HANDOFF.md       # Detailed MCP JSON cheat sheet & 8-step production SOP
├── SCOPE.md              # Clean-room architectural specification
├── .env.example          # Environment variable template
├── .mcp.json.example     # Portable stdio MCP configuration template
└── LICENSE               # MIT License
```

</details>

## License

MIT — see [LICENSE](LICENSE).
