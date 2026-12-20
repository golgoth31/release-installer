# Conventions

- New cobra commands: file in `cmd/`, `rootCmd.AddCommand` in `init()`, reuse package-level `conf`/`out`.
- `//nolint:exhaustivestruct` is common on cobra commands and proto literals.
- Errors: mix of `%w` wrapping and `logger.StdLog.Fatal()`. Match the surrounding package.
- Logging import alias: `logger "github.com/golgoth31/release-installer/pkg/log"`.
- YAML install/reference docs use `apiVersion`/`kind`/`metadata`/`spec` (see `exemple.yaml`, `proto/`).
- Generated protobuf: edit `proto/*.proto`, regenerate, never patch `pkg/proto/**/*.pb.go` by hand.
- Tests live next to packages (`*_test.go`), not under `tests/unit`. Ginkgo suites use dot-imports.
- Version injection: GoReleaser sets `configs.Version`, `configs.Date`, `configs.BuiltBy`. Makefile `build_local` still references `configs.BuildDate` and `configs.GitCommit`, which do not exist on `configs`.
- Do not treat `AGENTS.md` layout (`internal/controller`, testify, bubbletea MVU) as the real architecture.