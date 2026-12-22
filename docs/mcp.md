# Use Canvas TUI with MCP

Use `canvas-tui mcp` to look up Canvas courses, deadlines, assignment instructions, posted grades, and visible feedback from Codex or another MCP host that supports local stdio servers. The host starts the command as a subprocess on the same machine.

Tool results, including private grades and feedback, go to the configured host and may enter your conversation. Use a host you trust with your Canvas data.

## Install Canvas TUI

MCP is included in the standard Canvas TUI build. From the checkout, install the executable with Cargo.

```sh
cargo install --locked --path .
```

If you build with `cargo build --locked --release`, point your host at `target/release/canvas-tui` (`canvas-tui.exe` on Windows). A smaller TUI-only build is available with `--no-default-features`.

## Register with Codex

1. [Configure your Canvas account](getting-started.md#2-find-your-canvas-base_url). The MCP server uses the same Canvas origin and credential settings as the terminal app.
2. Register the same executable you use for the terminal app. If `canvas-tui` is on your shell's `PATH`, run the following.

   ```sh
   codex mcp add canvas -- canvas-tui mcp
   codex mcp list
   ```

3. Open a new Codex session and use `/mcp` to check that the tools loaded. Try asking, “What assignments are due this week?” or “Show my posted grades in Biology and the feedback for Lab 3.”

To register by absolute path, add the following to `~/.codex/config.toml`. On Windows, TOML accepts forward slashes in paths.

```toml
[mcp_servers.canvas]
command = "C:/path/to/canvas-tui/target/release/canvas-tui.exe"
args = ["mcp"]
```

To select a separate Canvas config, use `args = ["mcp", "--config", "C:/path/to/canvas.toml"]`. If you configure Canvas through environment variables, add `env_vars = ["CANVAS_BASE_URL", "CANVAS_TOKEN"]` under the same table and set those variables in the environment that launches Codex. Include `CANVAS_CONFIG` when using it to select the file. For `auth_mode = "session_cookie"`, forward `CANVAS_COOKIE` in place of `CANVAS_TOKEN`. Keep token and cookie values out of the command arguments and Codex registration. [Codex MCP setup](https://learn.chatgpt.com/docs/extend/mcp?surface=cli) · [Canvas configuration precedence](configuration.md#config-file-location--precedence)

For another local MCP host, use the same executable, arguments, and environment forwarding in its stdio configuration.

## Register with Antigravity

Add a local stdio server with the absolute path to `canvas-tui` as `command` and `["mcp"]` as `args`. To use a specific Canvas config file, set `args` to `["mcp", "--config", "C:/path/to/canvas.toml"]`. The server answers Antigravity's discovery probe so the client can continue with the regular MCP handshake. [Antigravity MCP setup](https://antigravity.google/docs/mcp/)

## Tools

Pass course and assignment IDs as decimal strings, such as `"101"`. A paged result contains `items` and `next_cursor`. Pass `next_cursor` back as `cursor` with the same tool and filters for the next page. A null cursor marks the end. Cursors belong to the current server process.

| Tool | Inputs | Returns |
| --- | --- | --- |
| `list_courses` | Optional `cursor` | Active Canvas courses with `course_id` and `title`. |
| `list_assignments` | `course_id`, optional `cursor` | Assignment IDs, titles, dates, and submission status when available. |
| `list_upcoming_assignments` | `start`, `end`, optional `cursor` | Course and assignment IDs and titles, `due_at`, `planner_at`, and status in the requested Planner window. |
| `get_assignment` | `course_id`, `assignment_id` | Assignment title, dates, plain-text `description`, `description_truncated`, and `assignment_url`. |
| `get_course_grades` | `course_id`, optional `cursor` | Canvas-reported `current_percent` and `final_percent`, visibility flags, and a page of assignment grades for the signed-in student. |
| `get_assignment_feedback` | `course_id`, `assignment_id` | Visible `comments` and `rubric` feedback, posted grade details, and `assignment_url` for the signed-in student. |

The Planner tool echoes the requested window, which includes `start` and excludes `end` and can span up to 31 days. Use RFC 3339 timestamps with a timezone offset, such as `2026-09-01T00:00:00Z`. If Canvas provides a planner date in place of a due date, the result puts it in `planner_at`.

Grade details include the score, Canvas grade label, posting timestamp, and attempt when available. An unavailable score and a posted zero are distinct. `grade_matches_current_submission` can indicate a grade for an earlier attempt. Canvas can show feedback before posting a score, and instructors can hide totals or rubric points.

Feedback includes the submission and rubric comments Canvas returns, even when a grade is unposted. Rubric points require a posted grade and permission to view points. Check `comments_truncated` for shortened or omitted submission comments and `rubric_truncated` for shortened criterion descriptions, rating descriptions, or rubric comments, or omitted rubric entries. Open `assignment_url` in Canvas for attachments and document annotations.

## Try with fictional data

From the repository checkout, build the executable and start the demo Canvas server.

```sh
cargo build --locked
cargo run --locked --example demo_server
```

Save a separate `canvas-demo.toml` with the demo server's origin and synthetic token.

```toml
base_url = "http://127.0.0.1:7878"
auth_mode = "pat"
token = "demo-token"
```

Add a `canvas_demo` server entry in Codex. Use the absolute paths to the built executable and demo config. On Unix, the executable is `target/debug/canvas-tui`.

```toml
[mcp_servers.canvas_demo]
command = "C:/path/to/canvas-tui/target/debug/canvas-tui.exe"
args = ["mcp", "--config", "C:/path/to/canvas-demo.toml"]
```

Open a new Codex session, check `/mcp`, and ask the `canvas_demo` server to list courses, show posted grades for course `101`, or look up feedback on assignment `901` in that course. See [MCP troubleshooting](troubleshooting.md#mcp-server-fails-to-start-or-tools-are-missing) if the tools fail to load.

## Development checks

The default test suite exercises direct MCP initialization and the Antigravity discovery fallback against a fictional Canvas server. The release check workflow runs these tests on its platform matrix. To run only the MCP subprocess tests locally, use `cargo test --locked --test mcp_stdio`. Use the second command below to check the TUI-only build. [Standard development checks](../CONTRIBUTING.md#development-checks)

```sh
cargo test --locked
cargo test --locked --no-default-features
```
