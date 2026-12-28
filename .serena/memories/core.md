# Core

CLI `ri`: download and install GitHub release binaries from YAML definitions.

## Source map

- `src/main.rs`, `src/cli.rs`: CLI definitions and async dispatch.
- `src/config.rs`: YAML configuration and the fixed runtime state root.
- `src/definitions.rs`: serde models, validation, and JSON-to-YAML migration.
- `src/release.rs`: per-release state and path construction.
- `src/install.rs`, `src/remove.rs`, `src/update.rs`: transactional installation, removal, and updates.
- `src/archive.rs`: ZIP, TAR.GZ, XAR, and ODC CPIO extraction.
- `src/fsutil.rs`, `src/template.rs`, `src/network.rs`: safe filesystem operations, templates, and HTTP.
- `src/go_yaml.rs`: Go-compatible YAML emission.
- `tests/`: integration and regression tests.
- Definitions repository (external): `https://github.com/golgoth31/release-installer-definitions`.
- Releases: release-please on `master` opens release PRs; the Rust workflow builds artifacts after `release_created`.

## Invariants

- User state lives in `$HOME/.release-installer/` (`release-installer.yaml`, `version`, `references/`, `releases/`). Default install path is `~/bin`.
- Library code returns `Result`; there is no package-global release reference.
- The `myself` reference drives self-update; re-exec uses a definitions-only one-shot command.
- Trust the current Rust code over generic `AGENTS.md` layout suggestions.

See `mem:tech_stack`, `mem:conventions`, `mem:suggested_commands`, `mem:task_completion`.
