# release-installer

`ri` is a single-binary command-line tool that downloads and installs release binaries from YAML definitions. By default, definitions and installed-release state live in `$HOME/.release-installer`.

## Install

Download the binary for your platform from the [latest release](https://github.com/golgoth31/release-installer/releases/latest), check it against the `SHA256SUMS` file, and put it in your `PATH`:

```bash
install -m 755 ri_v1.2.3_darwin_arm64 ~/bin/ri   # adapt the version and platform
ri init                                          # download the release definitions
ri install terraform --version 0.13.2
```

If you use version 1.x, update to a 2.x release before you install this one. The 1.x state migration (`~/.release-installer/install`) is not part of the Rust implementation.

## Build with Cargo

Install a stable Rust toolchain, then run:

```bash
cargo build
cargo build --release
cargo test --all-targets
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
```

Local Make targets are also available: `make build`, `make test`, `make fmt` (check only), and `make lint`. The executable is `target/debug/ri` or `target/release/ri`; for example, `cargo run -- version` prints the build metadata.

Build metadata can be supplied with `RI_VERSION`, `RI_BUILD_DATE`, and `RI_BUILT_BY`.

## Configuration and definitions

The default configuration file is `$HOME/.release-installer/release-installer.yaml`. The state directory is exactly `$HOME/.release-installer`, independently of `--config`. Use the global `--config <FILE>` option to read another YAML configuration and `--debug` to print diagnostics to stderr.

```yaml
references:
  dir: references       # relative to the state directory
  repo: https://github.com/golgoth31/release-installer-definitions
releases:
  dir: releases
binary:
  dir: ~/bin            # default for --path
```

`ri init` creates this file if it is missing; no other command changes it. `references.dir` and `releases.dir` must be separate subdirectories of the state directory, because `ri init` and `ri update` replace the references directory as a whole.

Definitions use the YAML format shown in [`exemple.yaml`](exemple.yaml), including `apiVersion`, `kind`, `metadata`, and the `spec.repo`, `spec.file`, `spec.checksum`, and `spec.available` fields. The filename is the release name: save the example as `references/hugo.yaml` to run `ri install hugo`. For `mode: archive`, the binary is read from exactly `binaryPath/binary` inside the archive. Leave out the `available` entries that upstream does not publish; `ri` then reports that the platform is not available. `checksum.format` can be `sha256` or `sha512`.

Definitions that you add yourself are kept by `ri init`, unless a published definition has the same filename. `ri update` removes them.

Convert an existing JSON definition with:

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
- `--os`, `-o`: target OS, `linux`, `darwin` or `windows` (default: this host);
- `--arch`, `-a`: target architecture, `amd64`, `arm64`, `arm` or `386` (default: this host);
- `--path`, `-p`: destination for the versioned binary and its default link, which should be in your `PATH` (default: `binary.dir` from the configuration, or `~/bin`);
- `--default`, `-d`: activate this version's default link (the first installed version always becomes the default);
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

`clean` requires an explicit `<release>`; omitting it is a command-line usage error. `--version`, `-v` limits cleaning to one version. Without `--purge`, the active default version is preserved: `ri clean <release>` skips it and removes the others, and `--version` refuses it. `--purge`, `-p` also removes the default link and default-version marker when cleaning the active default.

### Update

```bash
ri update
ri update --force --path ~/bin
```

`update` checks the latest `ri` release and refreshes the YAML definitions. `--path`, `-p` sets the self-update link directory (default: `binary.dir` from the configuration, or `~/bin`), and `--force`, `-f` forces a self-update. A downloaded `ri` that does not run or reports another version is rejected before it replaces the current one.

## Rust artifact matrix

GitHub Actions builds the following artifacts for each release, and for each pull request as a check:

| Rust target | Artifact OS/architecture | Builder | Runner |
| --- | --- | --- | --- |
| `x86_64-unknown-linux-musl` | `linux` / `amd64` | `cross` | `ubuntu-latest` |
| `aarch64-unknown-linux-musl` | `linux` / `arm64` | `cross` | `ubuntu-latest` |
| `armv7-unknown-linux-musleabihf` | `linux` / `armv7` | `cross` | `ubuntu-latest` |
| `x86_64-apple-darwin` | `darwin` / `amd64` | Cargo | macOS |
| `aarch64-apple-darwin` | `darwin` / `arm64` | Cargo | macOS |

The Linux binaries are static, so they do not depend on the distribution's libc.

Each binary is named `ri_<version>_<os>_<arch>`, for example `ri_v1.2.3_linux_amd64`. The release also contains `ri_<version>_SHA256SUMS.txt`; CI verifies every binary with `sha256sum` or `shasum -a 256` before publishing.

`make artifacts` exposes the same five-target matrix locally and writes to `dist/`. It requires `cross` for the Linux targets and a suitably provisioned macOS targeting toolchain for both Darwin targets. Use `make -n artifacts` to inspect the commands without building. CI builds each target on its appropriate runner instead of requiring one host to cross-compile the whole matrix.

Releases are managed by release-please. A push to `master` opens or updates a release pull request; merging it creates the tag and the GitHub release, and the workflow then uploads the five binaries and the combined checksum file. Pushing a tag by hand does not start a build.
