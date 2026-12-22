# Configuration & CLI Reference

## Config File Location & Precedence

`canvas-tui` resolves `config.toml` in this order:

1. `--config <PATH>` CLI flag
2. `CANVAS_CONFIG` environment variable (must exist when set)
3. `$HOME/.config/canvas-tui/config.toml` (`%USERPROFILE%\.config\canvas-tui\config.toml` on Windows)
4. Platform config directory (`dirs::config_dir()/canvas-tui/config.toml`) when different from step 3
5. Legacy fallback: `~/.config/camino-tui/config.toml` (for users upgrading from the pre-rebrand name)

Unknown fields or malformed TOML fail startup with a redacted error message (never printing token values).

## `config.toml` Keys

```toml
# Required unless CANVAS_BASE_URL is set.
# Must be an HTTPS origin with no path beyond `/`, no query, no fragment, and no userinfo.
# Plain HTTP is allowed only for loopback addresses (127.0.0.1 / localhost / ::1).
base_url = "https://your-school.instructure.com"

# "pat" (default) or "session_cookie"
auth_mode = "pat"

# Used only when auth_mode = "pat" and CANVAS_TOKEN is not set.
# token = "personal-access-token"

# Optional absolute directory for downloaded files (defaults to your OS Downloads folder).
# If missing or relative, browsing continues to work and file actions report the error.
# download_dir = "C:/Users/you/Downloads"

# Optional opt-in mouse support (scroll wheel + click links in documents).
# Default: false (keeps native terminal click-and-drag text selection intact).
# When true, hold Shift while dragging to select text in most terminals.
mouse = false

# Save open tab routes to ~/.config/canvas-tui/session.json for `canvas-tui --recover`.
# Default: true. Set false to disable writing any session file.
persist_session = true
```

## Environment Variables

| Variable | Effect |
| --- | --- |
| `CANVAS_CONFIG` | Explicit path to `config.toml` (must exist). |
| `CANVAS_BASE_URL` | Overrides `base_url` from `config.toml`. |
| `CANVAS_TOKEN` | Overrides `token` in `config.toml` when `auth_mode = "pat"`. Present-but-empty is an error. |
| `CANVAS_COOKIE` | Required when `auth_mode = "session_cookie"`. Never read from `config.toml`. |

Credentials are validated as HTTP `HeaderValue`s, marked sensitive, redacted from `Debug` output and errors, and stripped immediately on cross-origin redirects.

## CLI Flags & Subcommands

```text
canvas-tui [OPTIONS] [SUBCOMMAND]
```

### Flags
| Flag | Description |
| --- | --- |
| `-h`, `--help` | Print usage and exit immediately. |
| `-v`, `-V`, `--version` | Print `canvas-tui <version>` and exit immediately. |
| `-r`, `--recover` | Restore open tabs from `~/.config/canvas-tui/session.json`. |
| `--config <PATH>` | Override `config.toml` path (also accepts `--config=<PATH>`). |

### Route Subcommands
| Command | Opens |
| --- | --- |
| `canvas-tui dashboard` | Dashboard (default) |
| `canvas-tui courses [present\|future\|past]` | Courses list (optional scope) |
| `canvas-tui course <course_id>` | Course Home |
| `canvas-tui modules <course_id>` | Course Modules |
| `canvas-tui grades <course_id>` | Grades & What-If calculator |
| `canvas-tui files <course_id>` | Course Files |
| `canvas-tui assignment <course_id> <assignment_id>` | Assignment detail |

`--recover` cannot be combined with a route subcommand.

### MCP Server

In a build with the optional `mcp` Cargo feature, `canvas-tui mcp [--config <PATH>]` starts the local stdio server used by MCP hosts. It uses the Canvas config and credential precedence above. Terminal settings such as `mouse`, `download_dir`, and `persist_session` apply to the interactive app. See [MCP setup](mcp.md) for build commands, client configuration, and the tool reference.

## How Session Recovery Works

- When `persist_session = true` (default), `canvas-tui` stores **only open tab routes** (route kind, course/item IDs, course scope, dashboard lane, home override, expanded module ID, active tab index) in `~/.config/canvas-tui/session.json`.
- It **never** stores tokens, cookies, page cursors, grades, student names, or HTML content.
- Launching `canvas-tui` **without** `--recover` does **not** overwrite an existing `session.json`. The snapshot is written atomically only after you actually navigate or change tabs (protecting against unexpected battery loss, crash, or closing the terminal window) and flushed on clean exit if changed.
- Running `canvas-tui --recover` (or `-r`) reopens those tabs and fetches fresh live data from Canvas.
