# AGENTS.md — AI Agent Setup & Operating Guide for FxckStudio v2.0

This document is the canonical reference for AI coding agents, MCP clients, and autonomous orchestrators operating **FxckStudio v2.0**.

---

## 1. System Overview & Workspace Map

FxckStudio compiles to a single Rust binary (`target/release/fxckstudio.exe`) that exposes:
- **MCP JSON-RPC 2.0** over **stdio** (`fxckstudio.exe serve`) and **HTTP** (`POST http://127.0.0.1:<port>/mcp`)
- **OpenAI-compatible `/v1` API** (`GET /v1/models`, `POST /v1/chat/completions` — JSON + SSE `stream: true`, `tools`/`tool_calls`)
- **Studio REST & WebSocket API** (`/api/providers`, `/api/produce`, `/api/annotations/fix`, `/api/agent/run`, `/api/settings/api`, `/api/mcp-config`, `/api/carousel/export`, `/api/styles/clone`)
- **Live Studio Web UI** (`http://127.0.0.1:<port>/`) + optional native WebView2 window

| Path | Purpose |
|---|---|
| `crates/fp-core/src/lib.rs` | Workspace/project/style filesystem ops, path confinement, annotations, layer edits, persistent memory (`memory/rules.json`, `memory/script-styles.json`) |
| `crates/fp-render/src/` | Warm headless Chromium CDP pool (`lib.rs`), FFmpeg `-15 LUFS` mix (`audio.rs`), Qwen3-TTS daemon + SAPI fallback (`voice.rs`) |
| `crates/fp-studio/src/` | HTTP/WS server (`lib.rs`), 8-provider engine (`providers.rs`), OpenAI `/v1` API (`openai_api.rs`), autonomous agent (`agent.rs`), Web UI (`studio_ui.html`) |
| `crates/fp-qa/src/lib.rs` | FFprobe/FFmpeg QA audit (resolution, fps, black/freeze spans, LUFS, true peak) |
| `crates/fp-mcp/src/main.rs` | CLI (`serve`, `preview`, `render`, `qa`, `config`) + 32-tool MCP server + MCP Prompts/Resources |
| `styles/` | 48 style packs (`kit.json`, `SKILL.md`, `template/`) + shared deterministic engine (`styles/_engine/runtime.js`) |
| `skills/` | 6 MCP skill playbooks (`viral-short-workflow`, `style-director`, `script-writer`, `circle-note-fixer`, `carousel-builder`, `style-cloner`) |
| `tools/tts/qwen3_tts.py` | Local Qwen3-TTS (`Aiden`) warm CUDA HTTP daemon + faster-whisper word aligner |
| `scripts/` | Headless verification suites (`verify_ui.py`, `verify_mcp.py`, `verify_leaks.py`) and release packager (`build_release.ps1`) |

---

## 2. First-Time Build & Headless Launch

Always run with `FXCK_HEADLESS=1` (or `--headless`) in automated/agent environments so the native WebView2 desktop window does not pop up.

```powershell
# 1. Verify Rust toolchain & build
cargo test --quiet
cargo build --release

# 2. Start headless Studio + HTTP MCP + OpenAI /v1 server
$env:FXCK_HEADLESS = "1"
.\target\release\fxckstudio.exe serve --root "<STUDIO_ROOT>" --project demo-short --port 4173 --headless
```

---

## 3. Connecting AI Clients

### A. Auto-Generate Exact Client Configs
Use the built-in config generator for any supported client:
```powershell
.\target\release\fxckstudio.exe config --client <CLIENT> --project demo-short --port 4173
```
Supported `<CLIENT>` values:
- `claude` — Claude Desktop / Claude Code stdio MCP config
- `codex` — OpenAI Codex CLI MCP config
- `opencode` — OpenCode MCP config
- `antigravity` — Antigravity (`agy`) MCP config
- `cursor` — Cursor `.cursor/mcp.json`
- `muse` — Muse Code `.mcp.json`
- `openai` — OpenAI SDK / compatible client config (`base_url: http://127.0.0.1:4173/v1`)
- `http` — Raw HTTP MCP endpoint (`POST http://127.0.0.1:4173/mcp`)

### B. Stdio MCP (`.mcp.json`)
Copy `.mcp.json.example` to `.mcp.json` (gitignored) and replace `<STUDIO_ROOT>` with the absolute path to this repository:
```json
{
  "mcpServers": {
    "fxckstudio": {
      "command": "<STUDIO_ROOT>\\target\\release\\fxckstudio.exe",
      "args": ["--root", "<STUDIO_ROOT>", "serve", "--project", "demo-short", "--port", "4173"]
    }
  }
}
```

### C. HTTP MCP (`POST /mcp`)
Send standard JSON-RPC 2.0 requests (`initialize`, `tools/list`, `tools/call`, `prompts/list`, `prompts/get`, `resources/list`, `resources/read`) to `http://127.0.0.1:4173/mcp`.

### D. OpenAI-Compatible `/v1` Endpoint
Point any OpenAI-compatible SDK, IDE, or agent framework at:
- **Base URL:** `http://127.0.0.1:4173/v1`
- **API Key:** any non-empty placeholder (e.g. `local`)
- **Models (`GET /v1/models`):**
  - `fxckstudio-agent` — Routes the request through FxckStudio's autonomous multi-turn tool-calling agent (can scaffold, write code, generate voice, mix audio, render, and QA automatically).
  - Direct provider models (e.g. `codex/...`, `claude/...`, `opencode/...`, `antigravity/...`, `openai/...`, `gemini/...`, `ollama/...`) — Pass-through to the configured provider with full tool-calling and SSE `stream: true` support.

---

## 4. 8-Provider Engine Matrix

Inspect live provider readiness at any time via `GET /api/providers` or MCP tool `studio_provider_status`.

| Provider ID | Transports | API Key Env Vars | Local CLI Binary |
|---|---|---|---|
| `codex` | `auto`, `api`, `cli` | `CODEX_API_KEY`, `OPENAI_API_KEY` | `codex` |
| `claude` | `auto`, `api`, `cli` | `ANTHROPIC_API_KEY`, `CLAUDE_API_KEY` | `claude` |
| `opencode` | `auto`, `api`, `cli` | `OPENCODE_API_KEY`, `OPENAI_API_KEY` | `opencode` |
| `antigravity` | `auto`, `api`, `cli` | `ANTIGRAVITY_API_KEY`, `AGY_API_KEY` | `agy` |
| `openai` | `api` | `OPENAI_API_KEY` | — |
| `openai-compatible` | `api` | `OPENAI_API_KEY` (+ custom `base_url`) | — |
| `gemini` | `api` | `GEMINI_API_KEY`, `GOOGLE_API_KEY` | — |
| `ollama` | `api` (local HTTP) | None (`http://127.0.0.1:11434`) | — |

Provider settings configured through the UI (`POST /api/settings/api`) are stored locally in `.fxckstudio/api-config.json` (gitignored, keys masked in responses).

---

## 5. Autonomous vs. Granular MCP Workflows

### Prefer Single-Call Autonomous Tools First
To avoid multi-turn MCP ping-pong, prefer these 4 autonomous tools whenever appropriate:
1. **`studio_produce_short`** — End-to-end production from a topic/brief (picks style, scaffolds project, writes script & scene, synthesizes voice, mixes `-15 LUFS` audio, renders MP4, runs QA).
2. **`studio_run_agent`** — Runs the built-in multi-turn tool-calling agent for complex creative or editing requests on an existing project.
3. **`studio_fix_annotations`** — Reads all open Circle-to-Edit human annotations on the active project, applies targeted fixes, and verifies frames.
4. **`studio_provider_status`** — Returns live readiness for all 8 providers and their `api`/`cli` transports.

### Granular 28-Tool Reference (Direct Control)
- **Workspace & Styles:** `studio_list_styles`, `studio_list_projects`, `studio_open_project`, `studio_create_project`, `studio_start_short`, `studio_get_step_guide`, `studio_update_step`, `style_clone_from_video`
- **Skills, Memory & Scripts:** `studio_list_skills`, `studio_get_skill`, `memory_read`, `memory_add_rule`, `script_list_archetypes`
- **Project Files:** `project_tree`, `project_read`, `project_write`, `project_patch`
- **Visual Preview & Circle-to-Edit:** `preview_seek`, `preview_contact_sheet`, `preview_inspect_scene`, `preview_get_annotations`, `preview_apply_edit`
- **Voice, Audio & Assets:** `voice_generate` (`backend: "auto" | "qwen3" | "sapi"`), `audio_mix` (supports `@sfx/whoosh.wav`, `@sfx/impact.wav`, `@sfx/pop.wav`, `@sfx/riser.wav`, `@sfx/ding.wav`, `@sfx/tick.wav`), `asset_list`, `asset_import`
- **Render & QA:** `studio_render` (`workers: 3`, `h264_nvenc` with `libx264` fallback), `studio_qa_audit`

### Recommended Production SOP (Granular)
1. Read persistent rules (`memory_read` or `fxckstudio://memory/rules.json`) and relevant skill (`studio_get_skill`).
2. List/choose a style (`studio_list_styles`) and scaffold (`studio_create_project` or `studio_start_short`).
3. Generate narration + word timestamps (`voice_generate` with `backend: "auto"`).
4. Write/patch `scene.js` and `index.html` (`project_write` / `project_patch`) synced to `data/words.json`.
5. Mix voice + optional music + `@sfx/*` hits to `-15 LUFS` (`audio_mix`).
6. Visually inspect with `preview_contact_sheet` (3x3) and `preview_seek` PNGs; check `preview_get_annotations`.
7. Render (`studio_render`) and pass `studio_qa_audit` (0 black/freeze frames, target LUFS, 1080x1920 @ 30fps).

---

## 6. Verification Gates & Engineering Rules

Before finishing any code change in this repository, run all applicable headless gates:

```powershell
$env:FXCK_HEADLESS = "1"
cargo test --quiet                     # Must pass 100% with 0 warnings
cargo build --release                  # Must compile with 0 warnings
python -X utf8 scripts\verify_ui.py    # 64/64 UI + JS exception checks
python -X utf8 scripts\verify_mcp.py   # 167/167 end-to-end MCP + render + provider checks (~110s)
python -X utf8 scripts\verify_leaks.py # 28/28 process, VRAM & temp-dir zero-leakage checks
```

### Non-Negotiable Hygiene & Security Rules
- **Never commit secrets or local state:** `.env`, `.fxckstudio/`, `.mcp.json`, `projects/`, `memory/`, `target/`, `.venv-tts/`, `.cache/`, and `dist/` are gitignored and must stay untracked.
- **No hardcoded machine paths:** Never hardcode user home directories or drive-specific checkout paths in source, scripts, or docs. Use `<STUDIO_ROOT>` placeholders in docs and relative or CLI `--root` paths in code.
- **Zero-leakage discipline:** Every spawned child process (Chromium, FFmpeg, Python TTS daemon) must remain attached to the Windows Job Object and be reaped cleanly on shutdown.
