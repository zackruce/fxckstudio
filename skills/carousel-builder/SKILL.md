# Carousel Builder (MCP Skill)

Build 1080x1350 (4:5) multi-slide decks, one idea per slide.

## Workflow
1. `studio_start_short` with `category: "carousel"` (or a chosen carousel style id).
2. Outline: hook slide, one beat per slide, save-worthy closer. 5-7 slides is the sweet spot.
3. Write `slides[]` in the project's `style.json` (headline + body per slide); slide N renders at t = N-1 seconds.
4. Inspect every slide with `preview_seek` at t = 0, 1, 2, ... before export.
5. Export slide PNGs with the studio carousel export (`POST /api/carousel/export` in Pro/desktop), or render the swipe video with `studio_render`.
