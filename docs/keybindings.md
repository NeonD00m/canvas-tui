# Keybindings

## Global & Tabs

| Key | Action |
| --- | --- |
| `Ctrl+T` | Open a new Dashboard tab (max 9) |
| `Ctrl+W` | Close active tab (quits on the last tab) |
| `Tab` / `Shift+Tab` | Next / previous tab |
| `1`–`9` | Jump to tab position |
| `Alt+←` / `Alt+→` | Back / Forward history (12 entries per direction per tab) |
| `t` | Go to Dashboard |
| `c` | Go to Courses |
| `r` | Reload current view |
| `s` | Retry with a smaller page size after a `Limit` error |
| `Shift+O` | Open the current tab/route in your default web browser |
| `Ctrl+X` | Cancel an active file download |
| `q` / `Ctrl+C` | Quit |

## Dashboard

| Key | Action |
| --- | --- |
| `u` | **Upcoming** lane (today through +30 days) |
| `e` | **Recent** lane (yesterday through −7 days) |
| `x` | **Past** lane (30-day windows starting at days −8 to −37) |
| `o` | **To Do** lane (Canvas-provided slice) |
| `Shift+[` / `Shift+]` (`{` / `}`) | Step Past lane backward / forward in 30-day windows |
| `[` / `]` | Previous / next server page |
| `↑` / `↓`, `PageUp` / `PageDown` | Move selection |
| `Enter` | Open selected assignment or announcement |

## Courses

| Key | Action |
| --- | --- |
| `p` | **Present** enrollments (active available courses) |
| `f` | **Future** enrollments (published + unpublished courses starting in the future) |
| `x` | **Past** enrollments (ended or date-restricted courses) |
| `[` / `]` | Previous / next page (Present scope) |
| `↑` / `↓`, `PageUp` / `PageDown` | Move selection |
| `Enter` | Open course (shows a status notice on unpublished or date-restricted courses) |

## Inside Any Course

| Key | Action |
| --- | --- |
| `h` | Course Home (`default_view`) |
| `m` | Modules |
| `a` | Assignments list |
| `p` | People (Roster) |
| `g` | Grades & What-If calculator |
| `f` | Files |
| `Shift+P` | Swap active pane (Modules, Syllabus, Assignment, Files) |

## Documents, Pages, Wiki, Announcements & Assignment Descriptions

| Key | Action |
| --- | --- |
| `↑` / `↓`, `PageUp` / `PageDown` | Smooth line scrolling (clamped to actual reflowed pane height) |
| `n` / `Shift+N` | Cycle to next / previous link (auto-scrolls into view) |
| `Enter` | Open active link (Canvas files download & open natively; Canvas assignments/pages/announcements open in-app; external links open in browser) |
| `d` | Save-only when the active link is a Canvas file |
| `o` | Open the active link in your default web browser |
| `Shift+P` | Swap between Description and Submission & Rubric panes (Assignment view) |

## Grades & What-If Calculator

| Key | Action |
| --- | --- |
| `↑` / `↓`, `PageUp` / `PageDown` | Move selection |
| `v` | Toggle **Graded only** / **All eligible** |
| `Enter` | Open inline What-If score editor for the selected assignment |
| `Delete` | Clear the committed What-If override for the selected assignment |

While editing a score:
- Type `0`–`9` or `.` (up to 16 ASCII characters, max `1,000,000`; empty clears override).
- `Backspace` deletes the last character.
- `Enter` commits; `Esc` cancels and restores the committed projection.

## Files

| Key | Action |
| --- | --- |
| `Shift+P` | Switch between **Folders** and **Files** panes |
| `[` / `]` | Page the active pane independently |
| `Enter` on folder | Open subfolder |
| `Enter` on file | Reuse matching already-downloaded copy or download fresh, then open in default app |
| `d` on file | Always download a fresh copy (never clobbers existing files) |
| `Ctrl+X` | Cancel an active download |

## Mouse (when `mouse = true` in `config.toml`)

- **Scroll wheel**: scrolls the pane under the cursor.
- **Left-click on a link** inside a document/description: opens that link using the same hybrid behavior as `Enter`.
- **Selecting text to copy**: hold `Shift` while dragging in most terminals (Windows Terminal, iTerm2, Alacritty, Kitty).
