# Tech stack

- Rust 2024 edition, Cargo package `ri`.
- CLI: `clap`; configuration and definitions: `serde` + `serde_yaml`.
- HTTP: `reqwest` with rustls; async runtime: `tokio`.
- Templates: `gtmpl-ng` with Helm-compatible functions.
- Archives: `zip`, `tar`, `flate2`, `quick-xml`, and a local ODC CPIO parser.
- Transactions: `tempfile`, atomic writes, staging directories, backups, and rollback.
- Tests: `cargo test`; lint: `cargo clippy --all-targets -- -D warnings`; formatting: `cargo fmt`.
- Release: release-please on `master` opens release PRs and creates tags; the Rust GitHub Actions workflow builds static musl Linux `amd64`/`arm64`/`armv7` and macOS `amd64`/`arm64` artifacts.
- Serena: `rust-analyzer` through Rustup; OpenCode uses a local stdio MCP server launched through `uvx`.
