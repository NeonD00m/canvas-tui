# Charmbracelet VHS script for recording a PII-free demo GIF of canvas-tui.
#
# Prerequisites:
#   1. Install VHS: https://github.com/charmbracelet/vhs
#   2. Build/install canvas-tui:
#        cargo build --release --locked
#   3. Start the fictional demo server in another terminal:
#        cargo run --example demo_server
#   4. Run from the repository root:
#        vhs .demo/demo.tape

Output .demo/demo.gif

Set Shell "bash"
Set FontSize 15
Set Width 1200
Set Height 680
Set TypingSpeed 45ms
Set Theme "Catppuccin Mocha"

Env CANVAS_BASE_URL "http://127.0.0.1:7878"
Env CANVAS_TOKEN "demo-token"

# Launch cleanly before starting capture so the GIF opens straight inside canvas-tui.
Hide
Sleep 1s
Type "./target/release/canvas-tui.exe"
Enter
Sleep 2s
Show

# Dashboard
Sleep 1800ms

# Browse Courses: Present -> Future -> Present
Type "c"
Sleep 1500ms
Type "f"
Sleep 1500ms
Type "p"
Sleep 1000ms

# Open CS 101 Modules & expand Week 1
Enter
Sleep 1400ms
Enter
Sleep 1400ms

# Open Course Overview page (with interactive links) and cycle links
Enter
Sleep 1600ms
Type "n"
Sleep 1000ms
Type "n"
Sleep 1000ms

# Jump to Grades, toggle All eligible, and enter a What-If score
Type "g"
Sleep 1600ms
Type "v"
Sleep 1200ms
Enter
Sleep 600ms
Type "98"
Sleep 900ms
Enter
Sleep 2000ms

# Quit cleanly
Hide
Type "q"
Sleep 300ms
