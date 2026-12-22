# Troubleshooting

## `HTTP 403` on startup (`Session Error`)
- Check that your `base_url` is the exact HTTPS origin of your Canvas site (e.g., `https://your-school.instructure.com` — no `/api/v1` suffix).
- Older builds before commit `63d6022` omitted `User-Agent`, which Instructure's CloudFront WAF rejects with `403`. Update/reinstall from the latest commit.
- Verify your token has not expired or been revoked at `<base_url>/profile/settings`.

## `HTTP 403` on Files or People inside a specific course
Instructors can disable the **Files** or **People** navigation tabs for students. Canvas returns `403` on `/folders/root` or `/users` for those courses.
- **Tip for files:** Even when a course's Files tab is `403`, direct links to course files inside Modules, wiki pages, or assignment descriptions still work via `GET /api/v1/courses/{course}/files/{file}`. Cycle to the link with `n` and press `Enter`!

## `Authentication required (HTTP 401)` or HTML login response
- Your Personal Access Token may be expired, mistyped, or revoked, or your `session_cookie` has expired.
- Check that `CANVAS_TOKEN` is not set to an empty string in your shell (an empty `CANVAS_TOKEN` overrides `config.toml` and fails startup).

## `missing Canvas base_url`
`canvas-tui` no longer defaults to a specific university. Add:
```toml
base_url = "https://your-school.instructure.com"
```
to `~/.config/canvas-tui/config.toml` or export `CANVAS_BASE_URL`.

## Upgrading from `camino-tui`
- The config directory moved from `~/.config/camino-tui/` to `~/.config/canvas-tui/`.
- Existing `~/.config/camino-tui/config.toml` files still load as a fallback if `~/.config/canvas-tui/config.toml` does not exist.
- Copy your file over when convenient and uninstall the old binary with `cargo uninstall camino-tui`.

## Download errors or `save-only file type`
- Verify `download_dir` (if configured) is an **absolute path** that already exists and is writable.
- Executable, script, shortcut, and installer extensions (`.exe`, `.msi`, `.ps1`, `.bat`, `.lnk`, `.sh`, etc.) are saved to disk without auto-launching for safety.

## Can't drag-select text to copy
If you enabled `mouse = true` in `config.toml`, terminal mouse capture intercepts normal click-and-drag. Either:
- Hold **`Shift`** while dragging to select text, or
- Remove `mouse = true` (or set `mouse = false`) to disable mouse capture.

## Windows `Access is denied (os error 5)` when reinstalling
Close any running `canvas-tui.exe` window before running `cargo install --path . --locked --force` — Windows prevents overwriting an executable that is currently running.

## Rate limiting (`HTTP 429` or `HTTP 403` with exhausted quota)
`canvas-tui` retries automatically up to 2 times (honoring `Retry-After` up to 30 s) and releases the API permit while waiting. If the server requests a wait longer than 30 s, wait briefly and press `r` to reload.

## MCP server fails to start or tools are missing

- Check `codex mcp list` for the registration and `/mcp` in a new session for the connected tools. If the host reports that it cannot find the command, set `command` to the absolute executable path.
- Update the executable if `--help` lacks the `mcp` subcommand. If the diagnostic says MCP support is disabled, point the host at a standard installation. [Installation instructions](mcp.md#install-canvas-tui)
- Read the host's server diagnostics. A missing origin or credential usually means the host did not receive the environment you set in your shell. Use the `env_vars` setting or pass an absolute Canvas config path in `args`.
- If the process waits when launched by hand, test through the host. The `mcp` command expects requests through standard input. See [MCP setup](mcp.md#register-with-codex).
- If Antigravity reports `server/discover` followed by `EOF`, update the executable in its server configuration to a build that handles the discovery probe. [Antigravity setup](mcp.md#register-with-antigravity)

## Grades or feedback are missing in MCP

Check that the same student account can see the item in Canvas. Canvas can release feedback before posting a score and can hide course totals or rubric points. Follow the link from the feedback result to Canvas for attachments and document annotations. A permission error indicates the signed-in account cannot access that resource.
