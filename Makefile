VERSION ?= $(shell git describe --tags --always 2>/dev/null || printf dev)
DIST_DIR ?= dist
RI_VERSION ?= $(VERSION)
RI_BUILD_DATE ?= $(shell date -u +'%Y-%m-%dT%H:%M:%SZ')
RI_BUILT_BY ?= make

LINUX_AMD64_TARGET := x86_64-unknown-linux-musl
LINUX_ARM64_TARGET := aarch64-unknown-linux-musl
LINUX_ARMV7_TARGET := armv7-unknown-linux-musleabihf
DARWIN_AMD64_TARGET := x86_64-apple-darwin
DARWIN_ARM64_TARGET := aarch64-apple-darwin

ARTIFACT_NAMES := \
	ri_$(VERSION)_linux_amd64 \
	ri_$(VERSION)_linux_arm64 \
	ri_$(VERSION)_linux_armv7 \
	ri_$(VERSION)_darwin_amd64 \
	ri_$(VERSION)_darwin_arm64
SHA256 := $(shell if command -v sha256sum >/dev/null 2>&1; then printf sha256sum; else printf 'shasum -a 256'; fi)

.PHONY: build test lint fmt artifacts \
	artifact-linux-amd64 artifact-linux-arm64 artifact-linux-armv7 \
	artifact-darwin-amd64 artifact-darwin-arm64

build:
	cargo build

test:
	cargo test --all-targets

lint:
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt --check

# Only for artifacts: a new build date makes Cargo rebuild ri every time.
artifact-%: export RI_VERSION := $(RI_VERSION)
artifact-%: export RI_BUILD_DATE := $(RI_BUILD_DATE)
artifact-%: export RI_BUILT_BY := $(RI_BUILT_BY)

artifacts: artifact-linux-amd64 artifact-linux-arm64 artifact-linux-armv7 artifact-darwin-amd64 artifact-darwin-arm64
	cd $(DIST_DIR) && $(SHA256) $(ARTIFACT_NAMES) > ri_$(VERSION)_SHA256SUMS.txt
	cd $(DIST_DIR) && $(SHA256) -c ri_$(VERSION)_SHA256SUMS.txt

artifact-linux-amd64:
	cross build --release --locked --target $(LINUX_AMD64_TARGET)
	mkdir -p $(DIST_DIR)
	cp target/$(LINUX_AMD64_TARGET)/release/ri $(DIST_DIR)/ri_$(VERSION)_linux_amd64

artifact-linux-arm64:
	cross build --release --locked --target $(LINUX_ARM64_TARGET)
	mkdir -p $(DIST_DIR)
	cp target/$(LINUX_ARM64_TARGET)/release/ri $(DIST_DIR)/ri_$(VERSION)_linux_arm64

artifact-linux-armv7:
	cross build --release --locked --target $(LINUX_ARMV7_TARGET)
	mkdir -p $(DIST_DIR)
	cp target/$(LINUX_ARMV7_TARGET)/release/ri $(DIST_DIR)/ri_$(VERSION)_linux_armv7

artifact-darwin-amd64:
	cargo build --release --locked --target $(DARWIN_AMD64_TARGET)
	mkdir -p $(DIST_DIR)
	cp target/$(DARWIN_AMD64_TARGET)/release/ri $(DIST_DIR)/ri_$(VERSION)_darwin_amd64

artifact-darwin-arm64:
	cargo build --release --locked --target $(DARWIN_ARM64_TARGET)
	mkdir -p $(DIST_DIR)
	cp target/$(DARWIN_ARM64_TARGET)/release/ri $(DIST_DIR)/ri_$(VERSION)_darwin_arm64
