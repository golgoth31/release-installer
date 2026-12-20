# Tech stack

- Go module `github.com/golgoth31/release-installer`, `go 1.24` in `go.mod`. Lint CI uses Go `1.27.5`.
- CLI: `spf13/cobra` + `spf13/viper`.
- Manifests: protobuf (`proto/*.proto` -> `pkg/proto`) + YAML via `sigs.k8s.io/yaml`.
- GitHub API: `google/go-github/v32`. Downloads: `hashicorp/go-getter`.
- Logging: `rs/zerolog` through `pkg/log`. Colors: `logrusorgru/aurora`.
- Terminal UI bits: `charmbracelet/lipgloss`, `charmbracelet/bubbles/progress` in `pkg/output` and `pkg/progressbar` (not a full bubbletea app).
- Tests: Ginkgo/Gomega in `pkg/utils`; stdlib `testing` in `pkg/progressbar`. testify is not used.
- Release: GoReleaser (`.goreleaser.yaml`), binary name `ri`, linux/darwin amd64/arm64, CGO off.
- Lint: `.golangci.yml` (v1-era config). CI: `golangci-lint-action` with **v1.54.1**.
- Proto regen: `make build_proto` (Docker image `rvolosatovs/protoc:v6.0.1`).
- Dependency bots: `renovate.json` (grouped Go modules + GitHub Actions). Dependabot branches still exist on origin.