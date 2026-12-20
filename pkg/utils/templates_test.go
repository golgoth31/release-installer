package utils_test

import (
	"testing"

	release_proto "github.com/golgoth31/release-installer/pkg/proto/release"
	"github.com/golgoth31/release-installer/pkg/utils"
)

const (
	hugoSrcTemplate  = `{{ if eq .Os "windows" }}hugo_{{ trimPrefix "v" .Version }}_windows-{{ .Arch }}.zip{{ else if eq .Os "darwin" }}hugo_{{ trimPrefix "v" .Version }}_darwin-universal.pkg{{ else }}hugo_{{ trimPrefix "v" .Version }}_{{ .Os }}-{{ .Arch }}.tar.gz{{ end }}`
	hugoModeTemplate = `{{ if eq .Os "darwin" }}pkg{{ else }}archive{{ end }}`
)

func TestTemplateStringRelease_HugoReference(t *testing.T) {
	tests := []struct {
		os, arch string
		wantSrc  string
		wantMode string
	}{
		{os: "darwin", arch: "arm64", wantSrc: "hugo_0.172.4_darwin-universal.pkg", wantMode: "pkg"},
		{os: "linux", arch: "amd64", wantSrc: "hugo_0.172.4_linux-amd64.tar.gz", wantMode: "archive"},
		{os: "windows", arch: "amd64", wantSrc: "hugo_0.172.4_windows-amd64.zip", wantMode: "archive"},
	}

	for _, tt := range tests {
		t.Run(tt.os, func(t *testing.T) {
			rel := &release_proto.Release{
				Spec: &release_proto.Spec{Version: "v0.172.4", Os: tt.os, Arch: tt.arch},
			}

			src, err := utils.TemplateStringRelease(hugoSrcTemplate, rel)
			if err != nil {
				t.Fatal(err)
			}
			if src != tt.wantSrc {
				t.Fatalf("src = %q, want %q", src, tt.wantSrc)
			}

			mode, err := utils.TemplateStringRelease(hugoModeTemplate, rel)
			if err != nil {
				t.Fatal(err)
			}
			if mode != tt.wantMode {
				t.Fatalf("mode = %q, want %q", mode, tt.wantMode)
			}
		})
	}
}

func TestTemplateStringRelease_InvalidTemplate_ReturnsError(t *testing.T) {
	rel := &release_proto.Release{Spec: &release_proto.Spec{Os: "darwin"}}

	for _, input := range []string{`{{ if eq .Os "darwin" }}pkg`, `{{ .Missing }}`} {
		t.Run(input, func(t *testing.T) {
			if _, err := utils.TemplateStringRelease(input, rel); err == nil {
				t.Fatalf("TemplateStringRelease(%q) error = nil, want an error", input)
			}
		})
	}
}
