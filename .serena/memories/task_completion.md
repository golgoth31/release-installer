# Task completion

After a coding change:

1. `gofmt -w` on edited Go files.
2. `go test -v ./...`
3. `golangci-lint run` when Go sources changed. CI pins golangci-lint **v1.54.1** and Go **1.27.5**.
4. If `proto/*.proto` changed: `make build_proto` and include regenerated `pkg/proto` files.
5. If CLI flags/commands changed: sanity-check `go run main.go --help` (and the touched subcommand).

Do not treat Makefile `lint` as the gate; that recipe is commented out.