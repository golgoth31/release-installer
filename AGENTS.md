# Instructions

`ri` is a Rust command-line tool that downloads and installs release binaries from YAML definitions. There is no TUI and no server.

## Layout

- `src/main.rs`, `src/cli.rs`: entry point, `clap` commands and their output.
- `src/config.rs`, `src/definitions.rs`, `src/release.rs`: configuration, YAML models, and per-release paths.
- `src/install.rs`, `src/remove.rs`, `src/update.rs`: transactional operations.
- `src/archive.rs`, `src/xar.rs`, `src/fsutil.rs`, `src/network.rs`, `src/template.rs`: supporting I/O.
- `src/output.rs`: terminal output, color and download progress.
- `src/go_yaml.rs`: YAML output that is byte-compatible with the former Go implementation.
- `tests/`: integration tests. Unit tests live next to the code they need private access to.

## Rules

- Return `Result` with context (path, URL, release name). Never panic on user input.
- Validate paths before any I/O. Stage changes, activate them by rename, and roll back on failure.
- `PendingSwap`, `LinkBackup` and `RemovalTransaction` have no `Drop` rollback. Between activation and commit, handle errors explicitly instead of using `?`.
- Existing users have state and definitions written for the Go version, which omits empty and false fields. Do not make a field mandatory without checking `tests/fixtures/published/` and `tests/fixtures/go-manifest.yaml`.
- An installed `ri` runs `version` and `update-definitions` of the next version during self-update. Keep both compatible.
- Pass dependencies as arguments; avoid global state.
- Keep functions small, and avoid abstraction without a second use.

## Tests

- Write a failing test before a fix.
- Never use the real `HOME` or the network. Use temporary directories and `httpmock`.
- Inject I/O faults through function arguments, not global switches.
- Prefer table-driven tests for functions with many input variants.

## Checks

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```
