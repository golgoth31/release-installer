# release-installer

`ri` is a single-binary command-line tool that downloads and installs release binaries from YAML definitions. By default, definitions and installed-release state live in `$HOME/.release-installer`.

## Build with Cargo

Install a stable Rust toolchain, then run:

```bash
cargo build
cargo build --release
cargo test --all-targets
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

Local Make targets are also available: `make build`, `make test`, `make fmt`, and `make lint`. The executable is `target/debug/ri` or `target/release/ri`; for example, `cargo run -- version` prints the build metadata.

Build metadata can be supplied with `RI_VERSION`, `RI_BUILD_DATE`, and `RI_BUILT_BY`.

## Configuration and definitions

The default configuration file is `$HOME/.release-installer/release-installer.yaml`. The state directory is exactly `$HOME/.release-installer`, independently of `--config`. Use the global `--config <FILE>` option to read another YAML configuration and `--debug` to enable debug logging.

Definitions use the YAML format shown in [`exemple.yaml`](exemple.yaml), including `apiVersion`, `kind`, `metadata`, and the `spec.repo`, `spec.file`, `spec.checksum`, and `spec.available` fields. Convert an existing JSON definition with:

```bash
cargo run --bin migrate-definitions -- input.json output.yaml
```

## Commands

```text
ri init
ri install <release> --version <version> [options]
ri list [release] [--installed] [--number <number>] [--noformat]
ri clean <release> [--version <version>] [--purge]
ri remove <release> [--version <version>] [--purge]
ri update [--path <path>] [--force]
ri version
```

Global options are `--config <FILE>` and `--debug`.

### Install a release

```bash
ri install terraform --version 0.13.2 --default
```

Install options are:

- `--apiVersion`: installed-release API version (default: `install/v1`);
- `--os`, `-o`: target OS (default: `linux`);
- `--arch`, `-a`: target architecture (default: `amd64`);
- `--path`, `-p`: destination for the versioned binary and its default link, which should be in your `PATH` (default: `~/bin`);
- `--default`, `-d`: activate this version's default link;
- `--force`, `-f`: reinstall even when the version is already present.

### List releases

```bash
ri list                         # local definitions and their default versions
ri list --installed             # installed releases only
ri list terraform               # available upstream versions
ri list terraform --installed   # installed versions
ri list --noformat              # plain output without headings or symbols
```

`--number`, `-n` limits upstream version results and defaults to `5`.

### Clean or remove a release

```bash
ri clean terraform --version 0.13.2
ri remove terraform --version 0.13.2  # alias for clean
ri clean terraform --purge            # all versions, including the default
```

`clean` requires an explicit `<release>`; omitting it is a command-line usage error. `--version`, `-v` limits cleaning to one version. Without `--purge`, the active default version is preserved. `--purge`, `-p` also removes the default link and default-version marker when cleaning the active default.

### Update

```bash
ri update
ri update --force --path ~/bin
```

`update` checks the latest `ri` release and refreshes the YAML definitions. `--path`, `-p` sets the self-update link directory (default: `~/bin`), and `--force`, `-f` forces a self-update.

## Rust artifact matrix

Release tags matching `v*` build the following artifacts in GitHub Actions:

| Rust target | Artifact OS/architecture | Builder | Runner |
| --- | --- | --- | --- |
| `x86_64-unknown-linux-gnu` | `linux` / `amd64` | Cargo | `ubuntu-latest` |
| `aarch64-unknown-linux-gnu` | `linux` / `arm64` | `cross` | `ubuntu-latest` |
| `armv7-unknown-linux-gnueabihf` | `linux` / `armv7` | `cross` | `ubuntu-latest` |
| `x86_64-apple-darwin` | `darwin` / `amd64` | Cargo | macOS |
| `aarch64-apple-darwin` | `darwin` / `arm64` | Cargo | macOS |

Each binary is named `ri_<version>_<os>_<arch>`, for example `ri_v1.2.3_linux_amd64`. The release also contains `ri_<version>_SHA256SUMS.txt`; CI verifies every binary with `sha256sum` or `shasum -a 256` before publishing.

`make artifacts` exposes the same five-target matrix locally and writes to `dist/`. It requires `cross` for the two non-native Linux targets and a suitably provisioned macOS targeting toolchain for both Darwin targets. Use `make -n artifacts` to inspect the commands without building. CI builds each target on its appropriate runner instead of requiring one host to cross-compile the whole matrix.

Pushing a `v*` tag creates or updates the corresponding GitHub release with all five binaries and the combined checksum file.
