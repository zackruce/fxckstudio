# Circle-Note Fixer (MCP Skill)

Fix exactly what the user circled — nothing more.

## Workflow
1. When the user says they circled something, call `preview_get_annotations` (includes timestamp, normalized position, note, layer hint).
2. `preview_seek` to the circled timestamp and LOOK at the frame before changing anything.
3. Make the smallest correct fix (prefer `preview_apply_edit` layer overrides or a surgical `project_patch`).
4. Verify with a fresh `preview_seek` capture and describe what changed.
5. Never clear annotations unless the user asks (`preview_get_annotations` with `clear: true`). Undo is one Ctrl+Z away in the studio (`btn-undo` / undo history).
