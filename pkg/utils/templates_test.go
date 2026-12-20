package utils_test

import (
	"testing"

	release_proto "github.com/golgoth31/release-installer/pkg/proto/release"
	"github.com/golgoth31/release-installer/pkg/utils"
)

func TestTemplateStringRelease_HugoDarwin_UsesPkgAsset(t *testing.T) {
	rel := &release_proto.Release{
		Spec: &release_proto.Spec{
			Version: "v0.172.4",
			Os:      "darwin",
			Arch:    "arm64",
		},
	}

	src, err := utils.TemplateStringRelease(
		`{{ if eq .Os "windows" }}hugo_{{ trimPrefix "v" .Version }}_windows-{{ .Arch }}.zip{{ else if eq .Os "darwin" }}hugo_{{ trimPrefix "v" .Version }}_darwin-universal.pkg{{ else }}hugo_{{ trimPrefix "v" .Version }}_{{ .Os }}-{{ .Arch }}.tar.gz{{ end }}`,
		rel,
	)
	if err != nil {
		t.Fatal(err)
	}
	if src != "hugo_0.172.4_darwin-universal.pkg" {
		t.Fatalf("src = %q, want hugo_0.172.4_darwin-universal.pkg", src)
	}

	mode, err := utils.TemplateStringRelease(`{{ if eq .Os "darwin" }}pkg{{ else }}archive{{ end }}`, rel)
	if err != nil {
		t.Fatal(err)
	}
	if mode != "pkg" {
		t.Fatalf("mode = %q, want pkg", mode)
	}
}

func TestTemplateStringRelease_HugoLinux_UsesTarGzAsset(t *testing.T) {
	rel := &release_proto.Release{
		Spec: &release_proto.Spec{
			Version: "v0.172.4",
			Os:      "linux",
			Arch:    "amd64",
		},
	}

	src, err := utils.TemplateStringRelease(
		`{{ if eq .Os "windows" }}hugo_{{ trimPrefix "v" .Version }}_windows-{{ .Arch }}.zip{{ else if eq .Os "darwin" }}hugo_{{ trimPrefix "v" .Version }}_darwin-universal.pkg{{ else }}hugo_{{ trimPrefix "v" .Version }}_{{ .Os }}-{{ .Arch }}.tar.gz{{ end }}`,
		rel,
	)
	if err != nil {
		t.Fatal(err)
	}
	if src != "hugo_0.172.4_linux-amd64.tar.gz" {
		t.Fatalf("src = %q, want hugo_0.172.4_linux-amd64.tar.gz", src)
	}
}
