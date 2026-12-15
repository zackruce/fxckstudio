# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :---: |
| `2.2.x` (`main`) | Yes |
| `< 2.2.0` | No (upgrade to latest release) |

## Security Architecture Summary

FxckStudio is engineered as a local-first single-binary desktop & MCP engine:
- **Loopback-only HTTP/WS server:** Binds strictly to `127.0.0.1` (never `0.0.0.0`) with a locally generated persistent connection key (`.fxckstudio/studio-key.txt`).
- **Workspace & path confinement:** File reads, writes, patches, asset imports, style lookups, and `@sfx/` / `@music/` references pass through `fp_core::safe_join`, rejecting `..`, root escapes, drive prefixes, and NUL bytes.
- **No committed secrets:** Provider API keys configured in the Studio UI are stored locally in `.fxckstudio/api-config.json` (gitignored) and masked in API responses.
- **Provider & process safety:** HTTP provider calls validate `http://` / `https://` schemes before invoking `curl` with `--` argument separation; CLI provider invocations enforce timeouts and process-tree cleanup; spawned Chromium/TTS children join a Windows Job Object (`KILL_ON_JOB_CLOSE`) to prevent orphaned processes.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, submit a private report via the repository's **Security -> Advisories -> Report a vulnerability** tab on GitHub (`zackruce/fxckstudio`) with:
1. Affected version/commit, OS, and Rust/FFmpeg version.
2. Minimal reproduction steps or request payload.
3. Expected vs. actual security boundary behavior.
