# Kinetic Short — MCP Directing Guide

## Rules
1. Every frame must be **100% deterministic** from `time_s` (`renderFrame(t)`). Never rely on `Date.now()` or stateful physics that breaks scrubbing.
2. Keep text inside the safe Shorts zone (`x: 80..1000`, `y: 220..1580`) so TikTok/YouTube Shorts UI overlays never clip captions.
3. Expose `window.__fpSeek(t)` and `window.__fpInspect(t)` and respond to `hf-parent` (`play`, `pause`, `seek`) and `fp-parent` (`shots`) messages.
4. Read `data/fp-edits.json` so non-destructive layer offsets (`dx`, `dy`, `scale`, `opacity`, `hide`, `colors`) apply identically in live preview and final NVENC render.
5. After editing `scene.js`, call `preview_contact_sheet` or `preview_seek` over MCP to visually inspect framing before rendering.
