# Core

CLI `ri` (module `github.com/golgoth31/release-installer`): download/install GitHub release binaries from YAML definitions.

## Source map

- `main.go` -> `cmd.Execute()`
- `cmd/`: cobra commands (`init`, `install`, `list`, `update`, `clean`, `version`). Shared state: `conf`, `out`, flags. Commands register in `init()`.
- `internal/config`, `internal/default`, `internal/migration`: viper load, defaults, home-dir migration.
- `pkg/config`: runtime Config (release/reference paths).
- `pkg/reference`: YAML tool definitions under `~/.release-installer/references`.
- `pkg/release`: install/load/delete of a versioned binary; install metadata YAML under `~/.release-installer/releases/<name>/`.
- `pkg/proto/{common,reference,release}`: generated from `proto/*.proto`. Do not hand-edit `*.pb.go`.
- `pkg/utils`, `pkg/output`, `pkg/log`, `pkg/progressbar`: IO, CLI rendering, zerolog, download progress.
- `configs/`: ldflags version vars (`Version`, `Date`, `BuiltBy`).
- Definitions repo (external): `https://github.com/golgoth31/release-installer-definitions`.
- Releases: release-please on `master` (`.github/workflows/release.yml`) opens a release PR; merging it tags `vX.Y.Z` and GoReleaser attaches binaries. Version still comes from the git tag via ldflags.

## Invariants

- User state lives in `~/.release-installer/` (`release-installer.yaml`, `version`, `references/`, `releases/`). Default install path `~/bin`.
- `reference.New(..., "myself")` is the self-update path used by `ri update`.
- `AGENTS.md` is a generic Copilot template (TUI/MVU, testify, clean-architecture tree). Actual layout and tests differ; trust the code.
- Library code often `logger.StdLog.Fatal()` instead of returning errors.

See `mem:tech_stack`, `mem:conventions`, `mem:suggested_commands`, `mem:task_completion`.