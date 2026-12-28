# Suggested commands

From repo root:

- Tests: `cargo test --all-targets`
- Build: `cargo build --release`
- Run: `cargo run -- --help` or `cargo run -- <command>`
- Format: `cargo fmt --all`
- Lint: `cargo clippy --all-targets -- -D warnings`
- Artifacts: `make artifacts` (requires the relevant target toolchains; Linux cross-builds may need Zig or `cross`).
- Releases: pushing to `master` runs release-please; merging the release PR creates a tag and the Rust workflow builds and publishes artifacts. Config: `release-please-config.json`, `.release-please-manifest.json`.
- Serena: launch through `uvx --from git+https://github.com/oraios/serena serena ...`; OpenCode uses local stdio with `codemode: false`.

Darwin:

- Use `shasum -a 256` when `sha256sum` is unavailable.
- `date -u +'%Y-%m-%dT%H:%M:%SZ'` works on Darwin.

Installed CLI home: `$HOME/.release-installer/`; configuration flag: `--config`.
