# Muse Operator Playbook — FxckStudio v2.0

Written for Muse Code (and human directors) operating FxckStudio in
`<STUDIO_ROOT>\`. One idea in → one publishable 9:16 YouTube Short out:
script → neural voice → visuals → mix → render → QA PASS, with a human able to
scrub, annotate, and layer-edit the exact same live preview at every step.

---

## 1. Launch a production session

FxckStudio registers itself as an MCP server named `fxckstudio` over stdio, with
the live Studio HTTP/WebSocket server riding the same process/port.

**Recommended — workspace auto-load.** The repo root ships [.mcp.json](../.mcp.json):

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

Start Muse Code in the workspace with trust enabled so it loads that file:

```powershell
cd "<STUDIO_ROOT>"
muse --trust-workspace
```

All 21 `fxckstudio` tools then appear automatically. Naming convention in this
playbook: tool calls are written as the MCP `tools/call` arguments object, e.g.
`preview_seek {"time_s": 2.0}`.

**Fallbacks.**

```powershell
# Print the exact stdio config JSON for claude | cursor | muse | http
target\release\fxckstudio.exe config --client muse --project demo-short --port 4173

# Manual server (skip --root when cwd is the workspace root)
target\release\fxckstudio.exe serve --project demo-short --port 4173

# Preview-only (no stdio; POST /mcp still served on the same port)
target\release\fxckstudio.exe preview --project demo-short --port 4173 --open
```

Endpoints once running: Studio UI `http://127.0.0.1:4173/`, MCP HTTP
`POST http://127.0.0.1:4173/mcp`, preview iframe `/project/index.html?fplive=1`.

First-run gotchas:

- `serve`/`preview` auto-scaffold `demo-short` in a fresh bundle (no 404).
- Headless Chrome/Brave/Edge is auto-detected (`FP_BROWSER_PATH` overrides).
- Qwen3 needs `.venv-tts\Scripts\python.exe` + `tools\tts\qwen3_tts.py` +
  models cached under `.cache\hf` (1.7B primary, whisper-small). Without them,
  `backend: "auto"` voice falls back to Windows SAPI — never an error.
- Everything is local and zero-API-key. Nothing phones home.

---

## 2. The 21-tool cheat sheet

Arguments below are the exact `tools/call` `arguments` objects.

### Studio / project management

| Tool | Arguments | Does |
|---|---|---|
| `studio_list_styles` | `{}` | Lists the 4 style packs (`kit.json` + step pipelines). |
| `studio_list_projects` | `{}` | Lists projects, active project, studio URL. |
| `studio_open_project` | `{"project": "demo-short"}` | Switches the active project; live preview hot-reloads. |
| `studio_create_project` | `{"name": "my-short", "style_id": "kinetic-short"}` | Scaffolds a project from a style template and opens it. `style_id` defaults to `kinetic-short`. |
| `studio_get_step_guide` | `{"project": "demo-short"}` | Reads the project's `SKILL.md` directing rules + checklist. Always read this first. |
| `studio_update_step` | `{"step_id": "voice", "status": "done"}` | Sets a checklist step (`pending`/`in_progress`/`done`) in `project.json`; Studio UI updates live. |

### Project files

| Tool | Arguments | Does |
|---|---|---|
| `project_tree` | `{"rel_path": "data"}` | Lists files + byte sizes (`rel_path` optional). |
| `project_read` | `{"rel_path": "scene.js", "start_line": 1, "end_line": 80}` | Line-numbered file read. |
| `project_write` | `{"rel_path": "scene.js", "content": "…"}` | Overwrites a file; instant same-frame preview hot-reload + revision bump. |
| `project_patch` | `{"rel_path": "scene.js", "old_text": "…", "new_text": "…"}` | Replaces a unique snippet; hot-reloads. |

### Preview eyes (warm headless Chrome)

| Tool | Arguments | Does |
|---|---|---|
| `preview_seek` | `{"time_s": 2.0, "width": 432, "capture": true}` | Seeks the live preview and returns the frame as an MCP PNG image block. Revision-aware: unchanged workspace skips the page reload (warm seeks ≈ 80 ms median). `capture: false` seeks only. Default width 432, height follows aspect. |
| `preview_contact_sheet` | `{"cols": 3, "rows": 3, "cell_width": 270}` or `{"timestamps": [0.5, 2, 4]}` | Stitched timestamp-labeled grid PNG for pacing review. Always reloads fresh. |
| `preview_inspect_scene` | `{"time_s": 2.0}` | Shots/layers at `time_s` (page `window.__fpInspect` when exposed) + current edits + annotations. |
| `preview_get_annotations` | `{"clear": false}` | Reads human Circle-to-Edit annotations (`{time_s, x_norm, y_norm, radius_norm, note, layer_hint}`); `clear: true` empties them after reading. |
| `preview_apply_edit` | `{"layer_id": "headline", "dx": 25, "dy": -10, "scale": 1.1, "opacity": 0.9, "hide": false, "colors": {"ink": "#ffd166"}}` | Non-destructive layer overrides into `data/fp-edits.json` (defaults: `dx/dy 0`, `scale/opacity 1`, `hide false`); hot-reloads. |

### Render / QA / audio / voice / assets

| Tool | Arguments | Does |
|---|---|---|
| `studio_render` | `{"width": 1080, "height": 1920, "fps": 30, "workers": 3, "capture_format": "png", "encoder": "h264_nvenc", "out_file": "out/my-short.mp4"}` | Renders via warm CDP → piped FFmpeg, zero temp frames. `workers` 1–4 (default 3, parallel tabs); `capture_format: "jpeg"` = fast drafts, `"png"` = lossless master. NVENC failure auto-falls back to `libx264`. Returns frames/elapsed/workers/encoder. |
| `studio_qa_audit` | `{"video_path": "out/my-short.mp4"}` | ffprobe/ffmpeg audit: dims, fps, duration, black/freeze spans, integrated LUFS, true peak. Persists `qa/report.json`; gate = `passed: true`. Path may be absolute or project-relative; defaults to `out/<name>.mp4`. |
| `audio_mix` | `{"voice_file": "audio/voice.wav", "music_file": "audio/music.wav", "sfx": [{"file": "@sfx/whoosh.wav", "at_s": 0.4, "gain_db": -3}], "duck_music": true, "music_gain_db": -14, "target_lufs": -15, "out_file": "audio/mix.wav"}` | Stems → one 48 kHz stereo WAV: music ducking under voice, timed SFX (`@sfx/…` built-ins or project paths; `@music/…` library), two-pass EBU R128 loudnorm (default −15 LUFS). Sets `audio_file` in `project.json`; Studio reloads the audio live. |
| `voice_generate` | `{"text": "…", "backend": "qwen3", "speaker": "Aiden", "language": "English", "instruct": "Crisp Shorts storyteller", "update_duration": true}` | 48 kHz stereo WAV + exact `data/words.json` timings. `backend`: `"qwen3"` (local neural, warm daemon), `"auto"` (Qwen3 if installed else SAPI), `"sapi"` (Windows SAPI; `rate` −5..=5, `voice_name` substring). `update_duration: true` syncs `project.json` `duration_s` to `ceil_1dp(voice)`. |
| `asset_list` | `{}` | Project `assets/` files + shared library (`@sfx/…`, `@music/…`) with sizes/durations. |
| `asset_import` | `{"dest_rel": "hero.png", "source_path": "<ASSETS_DIR>\\hero.png"}` or `{"dest_rel": "dot.png", "base64_data": "…"}` | Copies/base64-decodes a file into project `assets/` (extension allow-list, path-escape rejected), probes metadata, returns `{asset_path, preview_url, bytes, media}`. |

Built-in SFX library (`@sfx/`): `whoosh.wav`, `impact.wav`, `pop.wav`,
`riser.wav`, `ding.wav`, `tick.wav` — all 48 kHz, ready for `audio_mix`.

---

## 3. Choosing a style pack

Call `studio_list_styles`, then pick by content shape — or just ask
`studio_get_step_guide` per style template. Defaults when unsure: `kinetic-short`.

| Style | Use when | Signature look |
|---|---|---|
| `kinetic-short` | Default. Hooks, listicles, explainers, any text-led Short. | 9:16 kinetic typography, deterministic scrub, layer overrides. 10 s template. |
| `story-card` | Narrative/story beats with one idea per shot. | Paper-grain dark editorial card, bold ink headline callouts, camera push-ins, word-synced captions. |
| `diorama-3d` | "Tiny world" explainers, comparisons, product/market metaphors. | Zero-CDN Canvas-3D isometric diorama: orbiting camera, floating plinth, rising pillars, comic ink, word captions. 12 s template, 8 steps. |
| `docu-broll` | You have real photos/clips to narrate over (import plates first). | Full-bleed Ken Burns zoom/pan in a comic-ink frame, split-hook headline bar, film grain + vignette, lower-third captions; placeholder plate until assets land. |

All four: 1080×1920 @ 30 fps, `window.__fpSeek(t)` deterministic seeking,
`data/words.json`-synced captions, `data/fp-edits.json` layer overrides.

---

## 4. The 8-Step Viral Short Production SOP

Follow the active project's checklist (`studio_get_step_guide` →
`studio_update_step` as you go). Steps map to the style pipelines
(`plan → voice/cues → build → check → sound → render → qa`).

**Step 1 — Script.** Write the hook + 3 beats as plain narration text (spoken
length ≈ duration: ~150 words ≈ 10 s at natural pace). Open/create the project:

```
studio_create_project {"name": "tiny-peaks", "style_id": "diorama-3d"}
studio_get_step_guide {}
```

**Step 2 — Voice.** Qwen3 `Aiden` with direction + duration sync (first call
loads the model into VRAM, ~45 s; later calls ~17 s and stay warm):

```
voice_generate {"text": "…full script…", "backend": "qwen3", "speaker": "Aiden",
                "instruct": "Energetic, crisp YouTube Shorts storyteller",
                "update_duration": true}
```

This writes `audio/voice.wav` + `data/words.json` (exact word timings) and sets
`project.json` duration. Check `word_count` matches your script and
`duration_s` looks right. (`backend: "auto"` is fine too; it resolves to Qwen3
here and SAPI on portable installs.)

**Step 3 — Plates/assets (docu-broll / any imported media).**

```
asset_list {}
asset_import {"dest_rel": "plate1.png", "source_path": "<ASSETS_DIR>\\plate1.png"}
```

**Step 4 — Visuals.** Edit `scene.js` (shot timestamps, copy, timing) and
`manifest.json`/`project.json` via `project_read` → `project_patch` /
`project_write`. Every write hot-reloads the studio preview and bumps the
workspace revision, so the next `preview_seek` reloads exactly once. Reuse
`data/words.json` timings for caption sync — never hand-invent timings.

**Step 5 — Visual check.** Look at the actual frames before rendering anything:

```
preview_contact_sheet {"cols": 3, "rows": 3, "cell_width": 270}
preview_seek {"time_s": 2.0}
preview_inspect_scene {"time_s": 2.0}
```

Fix framing/pacing/copy, re-check. Warm `preview_seek` calls on an unchanged
scene return in ~80 ms; after any edit the next seek reloads once, then is
warm again. Read human annotations with `preview_get_annotations` and apply
them via `preview_apply_edit` or a patch.

**Step 6 — Mix.** Voice + ducked music bed + timed SFX hits, normalized −15 LUFS:

```
audio_mix {"voice_file": "audio/voice.wav", "music_file": "audio/music.wav",
           "duck_music": true, "target_lufs": -15,
           "sfx": [{"file": "@sfx/whoosh.wav", "at_s": 0.4},
                   {"file": "@sfx/impact.wav", "at_s": 3.2, "gain_db": -2},
                   {"file": "@sfx/riser.wav", "at_s": 7.5}]}
```

`audio_mix` sets `audio_file` in `project.json` and broadcasts `audio_update`
so the Studio plays the fresh mix. Omit `music_file` for voice+SFX only.

**Step 7 — Render.** Fast JPEG draft first if iterating on timing; PNG master
for publish. Both use `workers: 3` parallel capture (540p ≈ 7 s, 1080p ≈ 13 s
per 10 s Short on the reference machine):

```
studio_render {"width": 540, "height": 960, "fps": 30, "workers": 3,
               "capture_format": "jpeg", "out_file": "out/draft.mp4"}
studio_render {"width": 1080, "height": 1920, "fps": 30, "workers": 3,
               "capture_format": "png", "encoder": "h264_nvenc",
               "out_file": "out/tiny-peaks.mp4"}
```

NVENC failure auto-retries on `libx264` (report's `encoder` field tells you
which ran). Progress streams to the Studio UI (`render_progress`).

**Step 8 — QA gate.** Ship only on PASS:

```
studio_qa_audit {"video_path": "out/tiny-peaks.mp4"}
```

`passed: true` requires correct dims/fps, `has_audio`, zero black/freeze
spans, sane LUFS/true-peak. The report persists to `qa/report.json` and the
Studio QA pill updates live. Mark steps done (`studio_update_step`) as you
complete them, then the MP4 in `out/` is the publish master.

Worked references already in `projects/`: `demo-short` (kinetic),
`story-demo` (story-card), `fxckstudio-showcase` (diorama-3d + Qwen3),
`docu-demo` (docu-broll plates), `voice-demo` (SAPI regression).

---

## 5. Live human + AI collaboration

The Studio UI (`http://127.0.0.1:<port>/`) is a shared surface, not a preview
afterthought. The human director and the AI operator work the same project at
the same time:

- **Circle-to-Edit annotations.** In the preview, the human circles a region
  at a timestamp and types a note. Annotations land in the project and are
  read by the operator with `preview_get_annotations {"clear": false}`
  (`{time_s, x_norm, y_norm, radius_norm, note, layer_hint}`), then cleared
  with `{"clear": true}` once addressed. Treat annotations as change requests
  at exact frames/positions — patch `scene.js` or apply a layer edit, then
  `preview_seek` the annotated timestamp to prove the fix.
- **Direct Layer Editor.** The human nudges headline/layer position, scale,
  opacity, hide, and colors in the UI; edits persist to `data/fp-edits.json`
  via `POST /api/edits` (reset via `POST /api/edits/reset`) and reload the
  preview instantly. The operator mirrors or adjusts them with
  `preview_apply_edit`. Partial edits keep defaults (`opacity` stays 1.0 when
  omitted) — never zeroed.
- **Follow-AI toggle.** When ON, the human's preview follows the operator:
  `preview_seek` broadcasts a WS `seek`, renders broadcast `activity` /
  `render_progress`, voice/mix broadcast `activity` / `audio_update`, QA
  broadcasts `qa_update`. When OFF, the human scrubs freely without being
  yanked around; operator seeks still capture frames over CDP regardless.
- **Open External Folder.** "Open Folder" (`POST /api/projects/open-path`)
  points the studio at any project directory outside `projects/` — useful for
  client folders. The operator then works that directory exactly like a
  native project (`studio_open_project` switches back).

Operator etiquette: announce seeks/renders (broadcasts are automatic), batch
file edits per visual pass (each `project_write`/`project_patch` reloads the
human's iframe), and always re-seek annotated timestamps after fixing.

---

## 6. Zero-leakage behavior (what to expect)

You never need to manage processes by hand:

- Graceful exit (MCP stdio EOF, Ctrl+C in `preview`, CLI `render` return —
  success or error) runs full shutdown: Chrome `Browser.close` → process-tree
  kill → reap → `%TEMP%\fxck-cdp-*` deletion; Qwen daemon `POST /shutdown`
  (CUDA release) → tree kill. Exit closes stdin → process exits code 0 with
  0 orphans, 0 temp dirs, VRAM at baseline.
- Hard kill (`proc.kill()`, Task Manager): the Windows Job Object
  (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, installed at startup) makes the
  kernel kill every child tree the instant `fxckstudio.exe` dies. The Qwen
  daemon additionally self-exits via its `--parent-pid` watchdog (~2 s).
- Warm pools stay warm across calls in one session (Chrome tab + Qwen model
  in VRAM ≈ 5.7 GB while hot). VRAM is flat across calls
  (`inference_mode` + per-call cache release) — no creep, and it releases
  fully on exit.
- If Chrome dies mid-session, the pool auto-recovers (fresh launch on next
  capture) instead of failing every call.

Do not kill `chrome.exe`/`python.exe` globally to "clean up" — unrelated
browsers and tools share those names. If you must sweep, match only
`fxck-cdp-*` profiles / `qwen3_tts.py` command lines (as
`scripts/verify_leaks.py` does).

---

## 7. Maintenance & verification

All gates must exit 0 with **0 warnings**:

```powershell
cargo test                                                     # 59 unit tests
cargo build --release                                          # lean binary (panic=abort, trimmed tokio)
python scripts\verify_leaks.py                                 # 28 checks: orphans, temp dirs, VRAM, warm seeks, renders, hard-kill
python scripts\verify_ui.py                                    # 25 checks: headless UI click-through, 0 JS errors, profile cleanup
python scripts\verify_mcp.py                                   # full 21-tool pipelines per project (long)
powershell -ExecutionPolicy Bypass -File scripts\build_release.ps1   # bundle + 5/5 clean-room smoke + zip
```

Notes:

- `verify_leaks.py` baseline asserts 0 orphan Chrome/Qwen/fxckstudio
  processes before it starts — stop stray studio sessions first.
- `verify_mcp.py` is the long gate (renders + two Qwen3 pipelines). It cleans
  its probe files (`probe-dot.png`, `probe-pop.wav`, `qa/verify-note.txt`)
  in `finally` and asserts 0 leftovers.
- `build_release.ps1` rebuilds, re-tests, rewrites `dist\FxckStudio.zip`,
  and cold-boots the bundle in `.cache\` (no `projects/`, no `.venv-tts`):
  auto-scaffold, `/api/projects`, `/api/styles`, 21 tools over HTTP, SAPI
  fallback voice. 5/5 required.
- Regenerate starter SFX only if `assets\sfx\` is damaged:
  `python scripts\generate_starter_sfx.py`.
- Workspace hygiene: model cache lives in `.cache\hf` (1.7B + whisper-small
  only — the 0.6B fallback weights were purged); the dead `uv` download cache
  was purged (`.venv-tts` is self-contained). Historical task files live in
  `docs\dev-history\`.

---

## 8. Troubleshooting quickies

| Symptom | Fix |
|---|---|
| `preview_seek` CDP error after long idle | Pool auto-recovers on next call; if it persists, restart the server (stale Chrome tree). |
| Voice `backend: "qwen3"` env-missing error | `.venv-tts` or `tools\tts\qwen3_tts.py` missing under `--root`; use `"auto"`/`"sapi"` for portable installs. |
| Render reports `libx264` encoder | NVENC unavailable/failed on this GPU/driver — expected fallback, still valid output. Force-check with `FP_FORCE_NVENC_FAIL=1` in tests only. |
| Studio preview stale after edit | Edits via tools bump the workspace revision + broadcast reload; external file saves are watcher-detected (~300 ms). Hard-refresh the iframe if a browser cached aggressively. |
| Port already in use | Another studio is running; use `--port 0` (ephemeral; printed to stderr) or stop the old session. |
| QA `passed: false` on LUFS | Re-run `audio_mix` with `target_lufs: -15`; check the mix actually muxed (`has_audio`). |

---

## 9. FxckStudio 2.0 playbook (native app, 48 styles, skills, two modes)

### 9.1 Native desktop window + auto-launch
- `fxckstudio.exe` (zero-arg double-click) and `serve` (MCP stdio) open the native
  `tao` + `wry` WebView2 window on the main thread; the Tokio runtime owns stdio/HTTP.
  MCP disconnect (stdin EOF) signals the window closed and
  `StudioState::shutdown().await` reaps Chrome/Qwen (Job Object backstop intact).
- Automation must stay headless: `FXCK_HEADLESS=1` or `--headless` on
  `serve`/`preview`. `--browser` additionally opens a browser tab. All four
  verification scripts set headless mode; never gate on a visible window.
- WebView2 profile persists in `<root>/.fxckstudio/webview/`; title bar uses the
  immersive dark-mode attribute so chrome matches `#0c0c0e`.

### 9.2 Start every video with `studio_start_short`
1. `memory_read` — user rules in `memory/rules.json` outrank your defaults.
2. `studio_start_short {idea, category?, aspect?}` with NO style → the studio opens
   its Pick-a-Style sheet (WS `select_style`) and you get filtered candidates.
3. Confirm with `preferred_style` → fresh unique project + `skill_md` +
   `memory_rules` + `next_steps`. Never blindly overwrite `demo-short`.
4. Skills: `studio_list_skills` / `studio_get_skill`, MCP `prompts/get`, or
   `fxckstudio://skills/*` resources. Archetypes: `script_list_archetypes`
   (6 built-ins + learned `memory/script-styles.json` voices).

### 9.3 Styles (48)
- Faceless 30 (incl. flagships `kinetic-short`, `story-card`, `diorama-3d`,
  `docu-broll`), Carousel 12 (1080×1350, slide N at t=N-1s, export via
  `POST /api/carousel/export`), AI Editor 6 (caption/framing overlays).
- Generated styles: tune `style.json` (layout/palette/texture/caption/motion);
  engine contract is `__fpSeek/__fpInspect` + `data/words.json` +
  `data/fp-edits.json` layers `background/visual/caption/progress`.
  Regenerate the library with `python scripts/generate_style_library.py`.
- Clone a look: `style_clone_from_video {name, video_paths[1..5]}` →
  `styles/custom-<slug>/` appears in `studio_list_styles` immediately.

### 9.4 Two modes (strict)
- **AI-Only MCP Mode (default):** circle-to-correct only. No inspector, no API
  settings. Your job: direct over MCP, honor annotations (`preview_get_annotations`
  → fix → `preview_seek` proof), Undo is the user's Ctrl+Z.
- **Pro Direct-API Mode:** full inspector/timeline/unlocks, carousel PNG export,
  and `POST /api/agent/run` (Claude/OpenAI/Gemini/Ollama from
  `/api/settings/api`, keys masked in `.fxckstudio/api-config.json`). No key =
  guided `needs_key` JSON — point the user at Settings or one-click MCP connect.
- Studio pages: Home (`What's the next video?` composer + mode pill), Projects
  (QA/export badges), Styles (tabs + cloner), Scripts (archetypes + Learn),
  Voice (Qwen3/SAPI lab + @sfx board), Memory & Skills (rules/skills/media),
  Editor. Rail + `Ctrl+K` palette navigate; modals work from every page.

### 9.5 Gates (0 warnings, exit 0)
`cargo test` → `cargo build --release` → `verify_ui.py` → `verify_leaks.py` →
`verify_mcp.py` (28 tools, prompts/resources, picker flow, cloner) →
`build_release.ps1` (48 styles + skills/memory bundle, 28-tool smoke).

