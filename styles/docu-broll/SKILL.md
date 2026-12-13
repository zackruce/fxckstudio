# Documentary B-Roll Short — MCP Directing Guide

A documentary / commentary Short built on **real imported media**: each
shot is a full-bleed visual plate (photo, still, or frame-grab) inside a
crisp comic-ink viewport frame, moved with a smooth Ken Burns zoom/pan,
and finished with a bold split-hook headline bar, film grain, a
lower-third vignette, and word-synced captions. Zero CDNs — everything is
deterministic Canvas 2D math in `template/scene.js` plus your own plates.

## Directing rules

1. **Import the plates first.** Bring visual plates / B-roll into the
   project with the `asset_import` MCP tool (`dest_rel` inside
   `assets/`, e.g. `plate1.png`, via `source_path` or `base64_data`), or
   drop files into `assets/` by hand. Supported images: `png`, `jpg`,
   `jpeg`, `webp`, `svg`. Import at 1080x1920 (or larger) so the
   Ken Burns zoom never upscales into mush; grain hides a lot, but
   resolution is still king.
2. **Configure `data/manifest.json`.** One entry per shot:
   `{ id, start, end, kicker, headline, image, panX, panY, zoomStart,
   zoomEnd, accent }`. Times are seconds (default four 3-second beats =
   12.0s), `headline` is an array of lines (a plain string also works),
   `image` is project-relative (e.g. `assets/plate1.png`), and `accent`
   is the shot's single accent hex. Keep shots contiguous: each `start`
   is the previous shot's `end`.
3. **Ken Burns: smooth zoom + pan, deterministic.** The plate is
   cover-fitted into the viewport frame and moved with
   `easeInOutCubic` progress across the shot: zoom lerps
   `zoomStart -> zoomEnd` while the focal point drifts
   `(panX, panY) * (eased - 0.5)`. Keep zooms gentle (1.02–1.25) and
   pans small (±60px) so the move reads as a slow documentary push, not
   a screensaver. The same `t` always draws the same pixels in live
   preview, CDP capture, and final render — no wall-clock, no random.
4. **Comic-ink documentary framing.** Plates render inside a crisp
   viewport frame (4px ink border, accent corner ticks) with subtle
   deterministic film grain and a lower-third vignette (the `vignette`
   layer). The `headline` layer is a bold split-hook bar overlapping
   the frame foot; the `kicker` sits above the frame. Max one accent
   hue per shot; ink is always `#0b1220`.
5. **Never render black.** If a plate has not been imported yet (or
   fails to load), the shot draws a rich deterministic editorial
   placeholder plate instead: blueprint grid, hatch field, geometric
   motion-graphic shapes, shot-index badge, and the expected
   `assets/…` path. Fresh projects scaffold, preview, and render
   cleanly before any media arrives — import plates until
   `preview_inspect_scene` reports them in `loaded_plates`.
6. **Safe Shorts zone.** Keep every element inside `x: 80..1000`,
   `y: 180..1700`: viewport frame `x 60..1020, y 250..1330`, headline
   bar overlapping its foot, captions below the bar, progress bar at
   the very bottom. Platform UI (title, buttons) lives at the edges —
   the plate, hook, and captions must survive it.
7. **Word-level captions from `data/words.json`.** Timed array
   `[{ "word": "...", "start": 0.0, "end": 0.42 }, ...]` covering the
   narration contiguously, word boundaries aligned to shot cuts. The
   caption layer draws the active shot's words: live word gets the
   accent pill, spoken words stay white, upcoming words stay dim.
   Re-time the voice? Run `voice_generate` with `update_duration: true`
   — captions and screenshots all follow.
8. **Voice: Qwen3-TTS `Aiden`.** Narrate with `voice_generate`
   (`backend: "qwen3"`, `speaker: "Aiden"`, `language: "English"`,
   optional `instruct`), which keeps the model hot in VRAM across calls
   and aligns `data/words.json` with faster-whisper. `backend: "auto"`
   falls back to Windows SAPI where no GPU env exists. Documentary
   delivery: warm, unhurried, one idea per shot.
9. **Sound follows picture.** Mix voice + ducked music bed + timed
   `@sfx/` hits (`riser` into a reveal, `impact` on the headline land,
   `whoosh` across a pan) with `audio_mix` (`-15 LUFS` target). The
   Studio preview plays the mixed track in lockstep, so check Ken Burns
   landings against SFX cues before rendering.
10. **Expose the live protocol.** Implement `window.__fpSeek(t)`
    (draws synchronously — the fast render path depends on it),
    `window.__fpInspect(t)` (layers `media_plate`, `vignette`,
    `kicker`, `headline`, `caption`, `progress_bar`, plus
    `loaded_plates`, `active_word`, shots, and the Ken Burns camera),
    `hf-parent` (`play`/`pause`/`seek`), and `fp-parent` (`shots` +
    `inspect` — the Studio Layer Editor reads `inspect.layers`).
    Read `data/fp-edits.json` so non-destructive layer overrides
    (`dx`, `dy`, `scale`, `opacity`, `hide`, `colors`) apply identically
    everywhere.
11. **Verify visually, then render.** Pull `preview_contact_sheet`
    (plate framing, Ken Burns position, headline-bar landings, active
    word on every tile), render the `png` master with
    `studio_render` (`workers: 3`), and finish with `studio_qa_audit`
    PASS (`has_audio`, no black/freeze spans).
