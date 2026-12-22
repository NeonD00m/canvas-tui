# Getting Started

This guide walks you through installing `canvas-tui`, finding your school's Canvas URL, creating an API token, and launching the app.

## 1. Install

### Download a prebuilt binary

Open [GitHub Releases](https://github.com/NeonD00m/canvas-tui/releases) and select the archive for your system. Use the Linux archive when running inside WSL.

| System | x64 | ARM64 |
| --- | --- | --- |
| Windows | `x86_64-pc-windows-msvc.zip` | `aarch64-pc-windows-msvc.zip` |
| Linux | `x86_64-unknown-linux-gnu.tar.gz` | `aarch64-unknown-linux-gnu.tar.gz` |
| macOS | `x86_64-apple-darwin.tar.gz` (Intel) | `aarch64-apple-darwin.tar.gz` (Apple silicon) |

Linux binaries are built and tested on Ubuntu 24.04 with glibc. For older systems, build from source.

Compare the archive's SHA-256 hash to its entry in `SHA256SUMS`. Use `Get-FileHash <archive> -Algorithm SHA256` in PowerShell, `sha256sum <archive>` on Linux, or `shasum -a 256 <archive>` on macOS. Extract the archive and move the executable to a directory on your `PATH`, or run it from the extracted directory.

### Build from source

Building from source requires Rust 1.97 or newer.

```bash
git clone https://github.com/NeonD00m/canvas-tui.git
cd canvas-tui
cargo install --path . --locked
```

Confirm installation:

```bash
canvas-tui --version
```

## 2. Find Your Canvas `base_url`

Open your school's Canvas site in a browser and copy **only the HTTPS origin** (scheme + hostname, no path like `/courses` or `/api/v1`):

| Example browser URL | Correct `base_url` |
| --- | --- |
| `https://canvas.instructure.com/courses/123` | `https://canvas.instructure.com` |
| `https://camino.instructure.com/profile/settings` | `https://camino.instructure.com` |
| `https://canvas.university.edu/` | `https://canvas.university.edu` |

`canvas-tui` requires `base_url` explicitly so you never accidentally point a token at the wrong institution. (`http://` is only allowed on loopback hosts like `127.0.0.1` for running `examples/demo_server.rs`.)

## 3. Generate a Personal Access Token (PAT)

1. Sign in to your Canvas site in a browser.
2. Go to **Account → Settings** (or `<base_url>/profile/settings`).
3. Scroll to **Approved Integrations** and click **+ New Access Token**.
4. Enter a purpose (e.g. `canvas-tui`), optionally set an expiration date, and click **Generate Token**.
5. Copy the token immediately — Canvas only displays it once.

> **Security:** Treat your PAT like your password. Do not commit it to git, paste it into issues, or share screenshots containing it.

## 4. Create `config.toml`

Create `~/.config/canvas-tui/config.toml` (on Windows: `%USERPROFILE%\.config\canvas-tui\config.toml`):

```toml
base_url = "https://your-school.instructure.com"
auth_mode = "pat"
token = "YOUR_PERSONAL_ACCESS_TOKEN"
```

Alternatively, omit `token` from the file and pass it through the `CANVAS_TOKEN` environment variable:

```powershell
# PowerShell
$env:CANVAS_BASE_URL = "https://your-school.instructure.com"
$env:CANVAS_TOKEN = "YOUR_PERSONAL_ACCESS_TOKEN"
canvas-tui
```

```bash
# Bash / zsh
export CANVAS_BASE_URL="https://your-school.instructure.com"
export CANVAS_TOKEN="YOUR_PERSONAL_ACCESS_TOKEN"
canvas-tui
```

## 5. Alternative: Session Cookie Mode

If your institution disables the **+ New Access Token** button under Account Settings, you can use `auth_mode = "session_cookie"` instead (only where permitted by your institution):

```toml
base_url = "https://your-school.instructure.com"
auth_mode = "session_cookie"
```

Then explicitly pass the `Cookie` header value through the environment variable `CANVAS_COOKIE` (`token` is rejected in `config.toml` under `session_cookie` mode). `canvas-tui` never imports cookies from your browser automatically and never switches auth modes on `401`/`403`.

## 6. First Launch

```bash
canvas-tui
```

- Press `c` to open **Courses**, then `f` for **Future** enrollments or `x` for **Past**.
- Press `r` to reload the current view.
- Press `Shift+O` from anywhere to open the current tab in your default web browser.
- Press `q` or `Ctrl+C` to quit cleanly.

If you want to try the app with fictional data first, see the **Try It Without Personal Data** section in [README.md](../README.md).

## Connect an MCP Host

Register `canvas-tui mcp` in Codex to use the Canvas setup you already use for the terminal app. The standard installation includes the server. See the [MCP guide](mcp.md) for registration and examples of course, grade, and feedback lookups.
