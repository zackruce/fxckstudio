# FxckStudio v1.0 — 1-Page Demo & Handoff Guide

One native Rust binary (`target\release\fxckstudio.exe`) = an MCP video studio:
live browser preview with synced audio, an AI that can *see* frames over MCP,
non-destructive edits, zero-API-key neural voiceovers (local Qwen3-TTS `Aiden`, SAPI fallback) with exact word timings,
audio mixing, GPU rendering, and automated QA — no
Electron, no upload, everything stays in `<STUDIO_ROOT>\`.

## Connect it (pick your client)

All clients register the same **stdio MCP server**: command = the exe,
args = `--root "<STUDIO_ROOT>" serve --project demo-short --port 4173`.
The server prints its live Studio URL (`http://127.0.0.1:4173/`) to stderr —
open that in a browser before you prompt (or add `--open` to `serve` /
`preview` and it launches the browser for you).

Fastest setup: `fxckstudio.exe config --client claude` (or `cursor` / `muse`)
prints the exact JSON below for *this* exe path and root, and
`config --client http` prints the HTTP endpoint details. Copy-paste either.

The same server also speaks **Streamable HTTP MCP** on the Studio port:
`POST http://127.0.0.1:4173/mcp` (JSON-RPC 2.0, CORS-preflighted) runs the
identical 21 tools against the same live state and warm browser pool —
for web MCP clients, `curl`, or anything that cannot spawn stdio.
`preview` serves the HTTP endpoint too, plus `POST /api/render` and
`POST /api/qa`, so preview-only mode is fully interactive.

- **Claude Desktop** — add to `%APPDATA%\Claude\claude_desktop_config.json`:
  ```json
  { "mcpServers": { "fxckstudio": {
      "command": "<STUDIO_ROOT>\\target\\release\\fxckstudio.exe",
      "args": ["--root", "<STUDIO_ROOT>", "serve", "--project", "demo-short", "--port", "4173"] } } }
  ```
  Restart Claude Desktop; the hammer/tools icon should list 21 tools.
- **Cursor** — same JSON under `"mcpServers"` in `.cursor/mcp.json` (workspace root).
- **Easy MCP** — add a *custom stdio server* with the command and args above.
- **Muse Code** — register a stdio MCP server with the same command/args
  (`--root "<STUDIO_ROOT>" serve …`), then start the session in
  `<STUDIO_ROOT>`; tools appear as `studio_*`, `preview_*`, `project_*`, `audio_mix`, `voice_generate`, `asset_list`, `asset_import`.

Prereqs on the machine: FFmpeg + FFprobe on PATH, and Chrome, Brave, or Edge
(headless capture). No API keys — the AI talks to the local binary only.

## Neural voice setup (optional, Qwen3-TTS `Aiden`)

The portable zip needs nothing: `voice_generate` with `backend: "auto"` speaks via Windows SAPI when no GPU env exists. On a CUDA PC, install the local neural engine once (everything stays inside `<STUDIO_ROOT>\`):

```powershell
$env:UV_CACHE_DIR = "<STUDIO_ROOT>\.cache\uv"; $env:HF_HOME = "<STUDIO_ROOT>\.cache\hf"; $env:HF_HUB_CACHE = "<STUDIO_ROOT>\.cache\hf\hub"
uv venv --python 3.12 "<STUDIO_ROOT>\.venv-tts"
uv pip install --python ".venv-tts\Scripts\python.exe" --index-url https://download.pytorch.org/whl/cu124 torch==2.5.1 torchaudio==2.5.1
uv pip install --python ".venv-tts\Scripts\python.exe" qwen-tts soundfile numpy faster-whisper
```

Then `voice_generate` with `backend: "qwen3"`, `speaker: "Aiden"`, `language: "English"`, and an optional `instruct` (e.g. `"Energetic, crisp YouTube Shorts storyteller"`) synthesizes locally on the GPU (warm VRAM daemon — first call loads the model, repeats are fast) and aligns `data/words.json` with faster-whisper. `backend: "sapi"` still forces Windows SAPI; `rate` −5..=5 applies to SAPI only. Built-in starter SFX live in `assets\sfx\` (`whoosh`, `impact`, `pop`, `riser`, `ding`, `tick`): pass `"@sfx/whoosh.wav"` etc. as `audio_mix` `sfx[].file`, list everything with `asset_list`, and drop new media into the active project with `asset_import` (`dest_rel` + `source_path` or `base64_data`).

## The 2-minute live demo

1. **(0:00) See it move.** Open the Studio URL. Press **Play**: the 9:16 canvas
   plays *with its soundtrack* — scrub or click shot chips and the audio
   follows in lockstep (try **Mute**). Projects (`demo-short`,
   `story-demo`, `voice-demo`, `diorama-demo`, `docu-demo`, `fxckstudio-showcase`) switch from the top-bar
   dropdown instantly, **+ New** creates a fresh project from any
   style pack without leaving the Studio, and **Open Folder** opens
   any external folder by path.
2. **(0:30) Give the AI eyes.** In your MCP chat: *"Seek to 4.2s and show me
   that frame"* (`preview_seek` returns a real PNG the model sees), then
   *"Contact sheet, 3×2"* — six timestamped frames for pacing checks.
3. **(1:00) Direct it.** *"Shift the headline down 40px and make the accent
   red"* (`preview_apply_edit`) — the preview updates live. No chat handy?
   The right-panel **Layer Editor** does the same by hand: pick a layer
   (populated live from the preview), nudge `dx`/`dy`/`scale`/`opacity`/
   `hide`, hit **Apply Edit** (`POST /api/edits`, same `data/fp-edits.json`).
   Circle-to-Edit:
   pause, drag a ring on the frame, leave a note; the AI reads it next turn,
   and saved notes reappear as pulsing rings on the preview whenever the
   playhead passes their timestamp. Undo everything with **Reset Edits**
   (right panel).
4. **(1:30) Sound.** *"Write the narration and voice it"* (`voice_generate`
   speaks your script offline — Qwen3-TTS `Aiden` neural voice when the GPU env is installed, Windows SAPI otherwise, no API key — and writes
   exact word timings to `data/words.json`, so story-card and diorama-3d captions highlight
   in sync; try `voice-demo` (SAPI) or `fxckstudio-showcase` (Qwen3 Aiden + `@sfx/` whoosh/impact mix)). Then
   *"Mix the stems in story-demo to −15 LUFS"*
   (`audio_mix` ducks music under voice, drops SFX chimes on cue, measures
   then linear-normalizes with two-pass loudnorm, sets `audio_file`).
   Press Play — it already syncs, loops seamlessly, and a fresh mix
   reloads in the browser instead of playing the stale cached copy.
5. **(2:00) Ship it.** *"Render a jpeg draft, check it, then render the PNG
   master and QA it"* (`studio_render` with `workers: 3` → `studio_qa_audit`;
   multi-tab parallel capture in one warm browser, progress bar in the
   Studio header). Or skip the chat: the header **Render MP4** and
   **Run QA** buttons do the same over HTTP. The QA pill flips to **PASS**
   without the preview reloading. Done: `out/*.mp4`.

## Handoff notes for devs

- **21 tools**: `studio_list_styles/projects/open_project/create_project/
  get_step_guide/update_step/render/qa_audit`, `project_tree/read/write/patch`,
  `preview_seek/contact_sheet/inspect_scene/get_annotations/apply_edit`,
  `audio_mix`, `voice_generate`, `asset_list`, `asset_import`. Styles: `kinetic-short`, `story-card`,
  `diorama-3d` (zero-CDN Canvas-2D 3D perspective diorama — orbiting
  floating plinth, rising pillars, tilted screens, comic-ink outlines),
  and `docu-broll` (documentary B-Roll Short — imported media plates
  from `data/manifest.json` with Ken Burns zoom/pan, comic-ink viewport
  frame, headline bar, grain/vignette, and placeholder plates until
  assets arrive).
  Projects: `demo-short`, `story-demo`, `voice-demo` (the SAPI
  voice → mix → render → QA pipeline showcase), `diorama-demo`
  (the same pipeline on the 3D style, created via `POST /api/projects/create`),
  and `docu-demo` (the plate-import + voice → mix → render → QA pipeline
  on `docu-broll`).
- Studio header **+ New** opens a Liquid Glass modal that lists every
  style (`GET /api/styles`, with a live blurb preview) and creates +
  switches to the new project (`POST /api/projects/create`; the WS
  `switched project` event reloads the preview cleanly at `0.0s`).
  **MCP Config** shows ready-to-paste Claude / Cursor / Muse (stdio)
  JSON and the HTTP `/mcp` endpoint from `GET /api/mcp-config` (clean
  paths for this exact exe + root) with 1-click Copy.
  **Open Folder** opens any external project folder by path
  (`POST /api/projects/open-path`; empty → `400`, missing → `404`) and
  the right-panel **Layer Editor** reads/writes `data/fp-edits.json`
  directly (`GET /api/edits` pre-fills it, `POST /api/edits` applies,
  `POST /api/edits/reset` clears) — the same file `preview_apply_edit`
  writes, with the layer list discovered live via `fp-parent` `inspect`.
- `voice_generate` is fully offline (Windows SAPI + FFmpeg): 48 kHz
  stereo WAV + exact `data/words.json` word timings, optional
  `voice_name` substring / `rate` −5..=5, and `update_duration` to sync
  `project.json`. `fxckstudio.exe config --client claude|cursor|muse|http`
  prints ready-to-paste client config for the current install.
- Renders gained a `workers` knob (default 3, 1..=4): parallel capture
  across tabs inside the single warm Chromium (`studio_render` arg,
  `--workers` CLI flag, `POST /api/render` body); `audio_mix` now uses
  two-pass loudnorm and reports `measured_lufs` / `two_pass`.
- Portable bundle: `powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1`
  builds `dist\FxckStudio\` (exe + all 4 `styles\` packs + `assets\sfx\` starter pack (6 WAVs) + `tools\tts\qwen3_tts.py` + docs +
  `start-fxckstudio.cmd` double-click launcher) plus `dist\FxckStudio.zip`,
  prints both folder and zip sizes in MB, and runs a clean-room
  cold-boot smoke test (fresh temp copy with no `projects\` yet →
  `preview` auto-scaffolds `demo-short` on first boot, no 404;
  `/`, `/project/index.html`, `/api/projects`, `/api/styles` (4 styles), and `POST /mcp` with
  21 tools are asserted, `voice_generate` auto-falls back to SAPI without `.venv-tts`, then the temp copy is deleted).
- Verify any install end-to-end: `python scripts\verify_mcp.py`
  (21 tools over stdio **and** HTTP `/mcp`, `serverInfo.name == fxckstudio` v1.0.0, a live WebSocket probe asserting
  step/audio/render/qa events with no spurious reloads from `out/`+`qa/`
  writes and a live reader thread at the end, the `voice-demo` voice→mix→render→QA pipeline, all 4 styles
  over `studio_list_styles` / `GET /api/styles` plus
  `GET /api/mcp-config`, the `diorama-demo` pipeline (`POST /api/projects/create`
  → voice → seek/contact sheet → mix → render → QA PASS), the `docu-demo`
  pipeline (plate `asset_import` → warm Qwen3 voice → mix → contact
  sheet → render → QA PASS), `/api/edits` + `/api/projects/open-path`
  endpoint checks, two-pass loudness,
  workers=1 vs workers=3 benchmarks, a full-HD 1080×1920 render, forced
  NVENC→libx264 fallback, QA on every master), and the browser audit
  `python scripts\verify_ui.py` (headless Chrome over raw CDP: real
  clicks through New/MCP Config/Open Folder modals, transport, Layer
  Editor apply/reset, and project switching with 0 JS/console errors).
- Architecture & full tool/HTTP schema: [`SCOPE.md`](SCOPE.md). Fallback test:
  set `FP_FORCE_NVENC_FAIL=1` before launching to prove CPU rendering works.
