# canvas-tui

A fast, minimal-RAM, read-only terminal UI client for **Canvas LMS**, built in Rust with [Ratatui](https://ratatui.rs/).

> Browse courses, modules, wiki pages, assignments, rubrics, grades (with live What-If calculations), and files from any Canvas instance without keeping a browser tab open.

![Demo placeholder — run `vhs .demo/demo.tape` against `cargo run --example demo_server` to generate `.demo/demo.gif`](.demo/demo.gif)

---

## Features

- **Tabbed browsing (up to 9 tabs)** with independent back/forward history, scroll offsets, module expansion, and tab-local What-If edits.
- **Dashboard & Courses**: Upcoming / Recent / Past (30-day windows) / To Do lanes; **Present / Future / Past** course scopes (including unpublished future courses and start-date notices).
- **Course views**: Dynamic landing mode (`feed`, `wiki`, `modules`, `syllabus`, `assignments`), expandable Modules, Wiki pages, Announcements, and Roster roles (with graceful per-view `403` handling when instructors hide tabs).
- **Interactive document links & smooth scrolling**: Cycle links with `n`/`Shift+N`, open Canvas file links natively (even when the Files tab returns `403`!), navigate Canvas assignments/pages/announcements in-app, open external URLs in your default browser, and press `Shift+O` to open the current tab in your browser.
- **Assignments & Rubrics**: Separate due/close dates, attempt history ordering, older-attempt grade warnings, and rubric criterion-to-assessment joins respecting `hide_points` / `hide_score_total`.
- **What-If Grade Calculator**: `Graded only` vs `All eligible`, weighted/points modes, Canvas drop rules (`drop_lowest`, `drop_highest`, `never_drop`), extra credit, and instant per-group live preview.
- **Built-in read-only MCP** for coursework, posted grades, and visible feedback in Codex or another local stdio host. The server uses the same Canvas credentials as the terminal app. [MCP setup](docs/mcp.md)
- **Streamed File Downloads & Reuse**: Dual independent pagers, 64 KiB streaming to temp files, Windows-safe filenames, permanent cross-origin credential stripping, and automatic reuse of matching already-downloaded files on `Enter`.
- **Route-only Session Recovery (`--recover`)**: Saves open tab routes (never tokens, grades, or cached bodies) on navigation changes and clean exit so you can recover tabs after a restart or battery loss.
- **Opt-in Mouse Support**: Set `mouse = true` in `config.toml` for scroll wheel and clicking links directly (disabled by default so terminal click-drag copy stays intact).

---

## Quick Start

### 1. Install

Download a Windows, Linux, or macOS archive from [GitHub Releases](https://github.com/NeonD00m/canvas-tui/releases), or build from source with Rust 1.97 or newer. [Installation instructions](docs/getting-started.md#1-install)

### 2. Configure `base_url` and your Canvas token
Create `~/.config/canvas-tui/config.toml` (Windows: `%USERPROFILE%\.config\canvas-tui\config.toml`):

```toml
# REQUIRED: Your institution's Canvas HTTPS origin (no trailing path like /api/v1)
base_url = "https://your-school.instructure.com"

# Personal Access Token from: <base_url>/profile/settings -> "+ New Access Token"
auth_mode = "pat"
token = "YOUR_PERSONAL_ACCESS_TOKEN"

# Optional settings:
# download_dir = "/path/to/Downloads"
# mouse = false            # Set true for scroll wheel & clickable links (Shift+drag to copy)
# persist_session = true   # Saves route-only tab list for `canvas-tui --recover`
```

> **Tip:** Prefer keeping your token in an environment variable (`CANVAS_TOKEN`) instead of disk, and make sure `base_url` matches the exact Canvas origin you see in your browser (e.g., `https://canvas.instructure.com` or `https://camino.instructure.com`).
> If your school disables manual PATs, see [Getting Started](docs/getting-started.md#alternative-session-cookie-mode) for `session_cookie` mode.

### 3. Run
```bash
canvas-tui                  # Open Dashboard
canvas-tui --recover        # Reopen your last saved tabs (-r)
canvas-tui courses future   # Jump straight to Future Enrollments
canvas-tui grades 101       # Jump straight to a course's Grades
canvas-tui --version        # Print version and exit (-v / -V)
```

---

## Try It Without Personal Data

A pure-stdlib fictional Canvas server is included so anyone can test `canvas-tui` or record a demo safely:

```bash
# Terminal 1
cargo run --example demo_server

# Terminal 2 (PowerShell)
$env:CANVAS_BASE_URL = "http://127.0.0.1:7878"
$env:CANVAS_TOKEN = "demo-token"
cargo run

# Terminal 2 (Bash / zsh)
CANVAS_BASE_URL=http://127.0.0.1:7878 CANVAS_TOKEN=demo-token cargo run
```

---

## Essential Shortcuts

| Key | Action |
| --- | --- |
| `t` / `c` | Dashboard / Courses |
| `p` / `f` / `x` (Courses) | Present / Future / Past enrollments |
| `h` / `m` / `a` / `p` / `g` / `f` (Course) | Home / Modules / Assignments / People / Grades / Files |
| `n` / `Shift+N` | Cycle links inside pages & descriptions |
| `Enter` / `d` | Open / download & save-only |
| `o` / `Shift+O` | Open selected link / current tab in browser |
| `↑` / `↓`, `PageUp` / `PageDown`, `Shift+P` | Scroll / swap panes |
| `Ctrl+T` / `Ctrl+W` / `Tab` / `1`–`9` | New tab / close tab / cycle / jump |
| `Alt+←` / `Alt+→` | Back / Forward history |
| `v` / `Enter` / `Delete` (Grades) | Toggle mode / edit What-If score / clear override |
| `q` / `Ctrl+C` | Quit |

See [Keybindings](docs/keybindings.md) for the complete reference.

---

## Documentation

- [Getting Started](docs/getting-started.md) — install, find your `base_url`, create a PAT, cookie fallback
- [Configuration & CLI](docs/configuration.md) — `config.toml`, env vars, CLI flags/subcommands, session recovery
- [MCP](docs/mcp.md) — connect a local host, browse tools, and try them with fictional data
- [Keybindings](docs/keybindings.md) — complete keyboard & mouse reference
- [Troubleshooting](docs/troubleshooting.md) — `403`, `401`, downloads, mouse copy/paste, Windows updates
- [Architecture](docs/architecture.md) — module layout, limits, API contracts, and grade math
- [Contributing](CONTRIBUTING.md) — development checks and privacy rules

---

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT License ([LICENSE-MIT](LICENSE-MIT))

at your option.
