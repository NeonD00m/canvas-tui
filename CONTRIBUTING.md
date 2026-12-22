# Contributing

Thank you for your interest in contributing to `canvas-tui`!

## Development Checks

Use Rust `1.97+` (edition `2024`). Before opening a pull request, run:

```bash
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The default test suite includes the MCP stdio integration test. When changing CLI dispatch or Cargo features, also check the TUI-only build with `--no-default-features`. [MCP development checks](docs/mcp.md#development-checks)

Try changes interactively against the fictional demo server:

```bash
cargo run --example demo_server
# In a second terminal:
CANVAS_BASE_URL=http://127.0.0.1:7878 CANVAS_TOKEN=demo-token cargo run
```

## Architecture & Module Boundaries

See [docs/architecture.md](docs/architecture.md) for the module ownership map, state contracts, pagination security rules, grade calculation algorithm, download guarantees, and memory limits.

## Privacy & Fixtures Rule

- **Never** commit real Personal Access Tokens, session cookies, student names, emails, course IDs, file IDs, or live browser captures.
- Use neutral domains (`canvas.example.edu`) and synthetic IDs (`101`, `202`, etc.) in tests and docs.
- Use loopback HTTP fixtures (`TcpListener`) for API unit tests.

## Licensing

By contributing, you agree that your contributions will be dual-licensed under `MIT OR Apache-2.0`, matching the repository license files.
