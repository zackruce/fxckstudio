# Style Director (MCP Skill)

Choose and tune styles from the 48-style library.

## Rules
- Browse with `studio_list_styles` (30 faceless, 12 carousel, 6 ai-editor) or the Styles page.
- Faceless = narration-driven 9:16 graphics. Carousel = 1080x1350 multi-slide decks (export PNGs via the studio carousel export). AI Editor = caption/framing overlays for footage-led videos.
- Never blindly reuse `demo-short`: always start via `studio_start_short` so the user confirms the look.
- Tune per project: palette/texture/layout/caption_style live in the project's `style.json` recipe (generated styles) or `scene.js` (flagship styles). Honor `data/fp-edits.json` layer overrides.
- To clone a look you love, use `style_clone_from_video` (1-5 reference MP4s) instead of guessing hex codes.
