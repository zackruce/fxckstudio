# Editorial Story Card — MCP Directing Guide

A dark-editorial / comic-ink story card: a paper-grain card pinned on a
near-black page, one bold colored headline callout per shot, and captions
that light up word by word in time with the voice.

## Directing rules

1. **Deterministic from `time_s`.** Every frame is `renderFrame(t)` only —
   no wall-clock, no unseeded randomness, no physics. The same `t` must
   draw the same pixels in live preview, CDP capture, and final render.
2. **Work in 3-second story beats.** Default shots are 3.0s each
   (`opening`, `ink`, `push`, `close` = 12.0s). One headline idea per shot;
   keep every element inside the safe Shorts zone (`x: 80..1000`,
   `y: 200..1620`) so platform UI never clips the card or captions.
3. **Camera: slow push-in, never a jump cut.** Each shot applies a smooth
   deterministic push-in — scale `1.00 -> 1.12` with an ease-in-out curve
   over the shot (`easeInOutCubic(localT / shotDur)`), plus a gentle
   pan (x drift ≤ 26px, y drift ≤ 14px). Cuts happen only at shot
   boundaries; the zoom makes still cards feel alive and keeps
   `freezedetect` happy (no 2s frozen spans).
4. **Word-level captions from `data/words.json`.** The voice script is a
   timed array `[{ "word": "...", "start": 0.0, "end": 0.42 }, ...]`
   covering 0..12s contiguously. The caption band draws the active shot's
   words from this file (never hard-coded strings in `scene.js`): the
   word whose `[start, end)` contains `t` is highlighted in the shot
   accent with a hand-underlined ink stroke and a slight scale pop;
   spoken words stay paper-white, upcoming words stay dim. Re-time the
   voice? Edit `words.json` — captions, the `voice.wav` cadence test bed,
   and screenshots all follow.
5. **Editorial ink discipline.** Paper card `#f2ead8` with deterministic
   grain specks and a 3px ink rule; headline callout is a saturated
   rotated block (accent fill, ink text) — exactly one per shot. Body
   copy is Georgia serif; kickers/labels are letterspaced sans. Max two
   accent hues per shot.
6. **Expose the live protocol.** Implement `window.__fpSeek(t)` (draws
   synchronously — the fast render path depends on it),
   `window.__fpInspect(t)` (shots, layers, active word), `hf-parent`
   (`play`/`pause`/`seek`), and `fp-parent` (`shots`). Read
   `data/fp-edits.json` so non-destructive layer overrides (`dx`, `dy`,
   `scale`, `opacity`, `hide`, `colors`) apply identically everywhere.
   Layers: `paper_card`, `kicker`, `headline`, `body`, `caption`,
   `progress_bar`.
7. **Sound follows picture.** Mix voice + ducked music + timed SFX with
   the `audio_mix` MCP tool (`-15 LUFS` target for Shorts); the Studio
   preview plays `audio_file` in lockstep with the scrubber, so check
   word highlights against the voice bed before rendering.
8. **Verify visually, then render.** After any edit, pull
   `preview_contact_sheet` (check push-in framing + active-word
   highlight on every tile), render a fast `jpeg` draft
   (`studio_render` with `capture_format: "jpeg"`) for pacing, then the
   lossless `png` master, and finish with `studio_qa_audit` PASS.
