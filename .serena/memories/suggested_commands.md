# Suggested commands

From repo root:

- Tests: `go test -v ./...` or `make test`
- Local binary: `make build_local` -> `./ri` (ldflags in Makefile)
- Run: `go run main.go --help` or `make run` (runs `go mod tidy` first)
- Format: `gofmt -w` / `goimports` on touched `.go` files
- Lint: `golangci-lint run` (Makefile `lint` target is commented out)
- Proto: `make build_proto` (needs Docker)
- Release snapshot locally: `goreleaser release --snapshot --clean` if goreleaser is installed
- Releases: push to `master` runs release-please; merge the release PR to tag and let GoReleaser publish binaries. Config: `release-please-config.json`, `.release-please-manifest.json`.

Darwin:

- Makefile checksums use `sha256sum`; on macOS use `shasum -a 256` if running those artifact targets by hand.
- `date -u +'%Y-%m-%dT%H:%M:%SZ'` in the Makefile works on Darwin.

Installed CLI home: `~/.release-installer/`. Config flag: `--config`.