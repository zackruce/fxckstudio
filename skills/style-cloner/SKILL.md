# Style Cloner (MCP Skill)

Reverse-engineer a reference video into a reusable style.

## Workflow
1. Collect 1-5 local MP4 paths (the user's own references or their exports).
2. Call `style_clone_from_video` with a display `name` and `video_paths`. FxckStudio measures geometry/fps with ffprobe, pacing with ffmpeg scene-cut detection (threshold 0.32), and palette/brightness from mid-frames.
3. The clone lands at `styles/custom-<slug>/` with a measured `style.json` recipe and immediately appears in `studio_list_styles` and the Styles page.
4. Direct the copy in `template/style.json` (shots, palette, texture, caption style), inspect with `preview_seek`, then render.
