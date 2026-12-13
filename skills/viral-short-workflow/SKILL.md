# Viral Short Workflow (MCP Skill)

End-to-end FxckStudio workflow for any connecting AI.

## Steps
1. Call `memory_read` first — persistent user rules outrank your defaults.
2. Call `studio_start_short` with the idea (and category/aspect when known) WITHOUT a style. The studio opens its style picker; confirm the user's pick by calling again with `preferred_style`.
3. Read the returned `skill_md` + `memory_rules`, then `studio_get_step_guide`.
4. Write the script (see `script-writer` skill), generate voice with `voice_generate` (`update_duration: true` when the narration defines the length), mix with `audio_mix` at -15 LUFS.
5. Inspect before you render: `preview_contact_sheet`, then `preview_seek` on any suspicious frame. Check `preview_get_annotations` if the user circled something.
6. Render with `studio_render`, audit with `studio_qa_audit`, and only call it done when QA passes.
