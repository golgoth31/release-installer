# Task completion

After a coding change:

1. Run `cargo fmt --all`.
2. Run `cargo test --all-targets`.
3. Run `cargo clippy --all-targets -- -D warnings`.
4. Run `cargo build --release`.
5. If CLI flags or commands changed, sanity-check `cargo run -- --help` and the touched subcommand.
6. If release workflow or release-please configuration changed, parse the YAML/JSON and verify the release-please integration.

Do not claim GitHub Actions execution or execution of Linux binaries on macOS without actually running them.
