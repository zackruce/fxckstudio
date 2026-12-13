# 3D Isometric Diorama — MCP Directing Guide

A floating miniature studio world built with a real perspective camera
in pure Canvas 2D: a multi-tier plinth, rising comparison pillars, and
tilted floating screens, all outlined in comic ink. Zero CDNs, zero
WebGL — the whole scene is deterministic math in `template/scene.js`.

## Directing rules

1. **Deterministic from `time_s`.** Every frame is `renderFrame(t)` only —
   no wall-clock, no unseeded randomness, no physics. The same `t` must
   draw the same pixels in live preview, CDP capture, and final render.
   Camera, pillar growth, floating-card sway, and contact shadows are
   all closed-form functions of `t`.
2. **Work in 3-second story beats.** Default shots are 3.0s each
   (`orbit`, `rise`, `screens`, `finale` = 12.0s). One idea per shot:
   orbit the world, rise the pillars, tilt the screens, pull back for
   the finale. Keep every element inside the safe Shorts zone
   (`x: 80..1000`, `y: 200..1620`) so platform UI never clips the
   stage, headline, or captions.
3. **Camera: orbit + push-in, never a jump cut.** The engine builds a
   real camera each frame (`eye`, `target`, `fov`) and sweeps yaw
   smoothly across shots (`-0.62 -> 0.66` rad) while the distance
   pushes in (`17.5 -> 12.8`) and pulls back for the finale. Interpolate
   with `easeInOutCubic(localT / shotDur)` so moves settle at shot
   boundaries but never freeze mid-shot — the continuous orbit is what
   keeps `freezedetect` happy (no 2s frozen spans).
4. **Painter's algorithm in true 3D.** Geometry is projected through
   the camera matrix and drawn back-to-front by average camera depth.
   Build new props as boxes (`addBox`) or tilted quads (`addCard`) in
   world space — never as flat 2D sprites pretending to be 3D.
5. **Comic-ink edges + directional light.** Every face gets a crisp
   2.5px ink outline (`#111827`). Shade faces dir­ectionally from a
   fixed key light: top faces brightest, front faces mid, side faces
   darkest, so plinth tiers and pillars read as solid volumes. Add a
   soft projected contact shadow (flat dark quad on the tier top)
   under every standing object. Max two accent hues per shot.
6. **Word-level captions from `data/words.json`.** Timed array
   `[{ "word": "...", "start": 0.0, "end": 0.42 }, ...]` covering
   0..12s contiguously, word boundaries aligned to shot cuts at
   3s/6s/9s. The caption band draws the active shot's words from this
   file (never hard-coded strings in `scene.js`): the live word gets
   the accent pill highlight, spoken words stay white, upcoming words
   stay dim. Re-time the voice? Edit `words.json` — captions and
   screenshots all follow (run `voice_generate` with
   `update_duration: true`).
7. **Expose the live protocol.** Implement `window.__fpSeek(t)`
   (draws synchronously — the fast render path depends on it),
   `window.__fpInspect(t)` (shots, camera `yaw`/`zoom`/`eye`/`target`/
   `fov`, active word, layers), `hf-parent` (`play`/`pause`/`seek`),
   and `fp-parent` (`shots`). Read `data/fp-edits.json` so
   non-destructive layer overrides (`dx`, `dy`, `scale`, `opacity`,
   `hide`, `colors`) apply identically everywhere.
   Layers: `stage_3d`, `kicker`, `headline`, `caption`, `progress_bar`.
8. **Sound follows picture.** Mix voice + ducked music + timed SFX
   with the `audio_mix` MCP tool (`-15 LUFS` target for Shorts); the
   Studio preview plays `audio_file` in lockstep with the scrubber, so
   check word highlights against the voice bed before rendering.
9. **Verify visually, then render.** After any edit, pull
   `preview_contact_sheet` (check orbit framing, pillar growth, and
   the active-word highlight on every tile), render a fast `jpeg`
   draft (`studio_render` with `capture_format: "jpeg"`) for pacing,
   then the lossless `png` master, and finish with
   `studio_qa_audit` PASS.
