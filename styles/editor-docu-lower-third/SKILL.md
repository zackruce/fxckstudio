# Editor Docu Lower-Third — MCP Directing Guide

Style `editor-docu-lower-third` (ai-editor). Layout `lower-third`, texture `cinematic`, caption style `boxed-news`. The look is driven by `template/style.json` through the shared engine in `engine.js`.

## Rules
1. Every frame is deterministic from `time_s` (`window.__fpSeek(t)`). No `Date.now()`, no randomness.
2. Keep text inside the safe zone so platform UI never clips it.
3. Expose `window.__fpSeek(t)` / `window.__fpInspect(t)` (engine-provided) and honor `hf-parent` / `fp-parent` preview messages.
4. Read `data/words.json` for word-synced captions and `data/fp-edits.json` for layer overrides (`background`, `visual`, `caption`, `progress`).
5. Tune palette, texture, layout, motion, and shot copy in `style.json`; inspect with `preview_seek` over MCP before rendering.
