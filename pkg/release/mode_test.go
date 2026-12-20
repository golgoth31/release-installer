package release

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/golgoth31/release-installer/pkg/utils"
	"github.com/golgoth31/release-installer/pkg/utils/pkgtest"
)

func TestParseReleaseMode(t *testing.T) {
	tests := []struct {
		raw     string
		want    releaseMode
		wantErr bool
	}{
		{raw: "file", want: modeFile},
		{raw: "archive", want: modeArchive},
		{raw: "pkg", want: modePkg},
		{raw: "\n  pkg \n", want: modePkg},
		{raw: "", wantErr: true},
		{raw: "dmg", wantErr: true},
		{raw: "Archive", wantErr: true},
	}

	for _, tt := range tests {
		t.Run(tt.raw, func(t *testing.T) {
			got, err := parseReleaseMode(tt.raw)
			if tt.wantErr {
				if !errors.Is(err, errUnknownMode) {
					t.Fatalf("parseReleaseMode(%q) error = %v, want errUnknownMode", tt.raw, err)
				}

				return
			}

			if err != nil || got != tt.want {
				t.Fatalf("parseReleaseMode(%q) = %q, %v; want %q", tt.raw, got, err, tt.want)
			}
		})
	}
}

func TestStageBinary_FileAndArchiveModes_ReturnDownloadedPath(t *testing.T) {
	workDir := t.TempDir()
	files := &releaseFiles{src: "tool_linux_amd64", binaryPath: "dist", binary: "tool"}

	tests := []struct {
		mode releaseMode
		want string
	}{
		{mode: modeFile, want: filepath.Join(workDir, "dist", "tool_linux_amd64")},
		{mode: modeArchive, want: filepath.Join(workDir, "dist", "tool")},
	}

	for _, tt := range tests {
		t.Run(string(tt.mode), func(t *testing.T) {
			got, err := stageBinary(tt.mode, workDir, files)
			if err != nil {
				t.Fatal(err)
			}

			if got != tt.want {
				t.Fatalf("stageBinary() = %q, want %q", got, tt.want)
			}
		})
	}
}

func TestStageBinary_PkgMode_ExtractsIntoMissingBinaryPath(t *testing.T) {
	workDir := t.TempDir()
	binary := []byte("hugo-binary")
	pkg := pkgtest.FlatPackage(t, pkgtest.Gzip(t, pkgtest.ODC(
		pkgtest.Dir("./usr/local/share/hugo"),
		pkgtest.RegularFile("./usr/local/bin/hugo", binary),
	)))

	if err := os.WriteFile(filepath.Join(workDir, "hugo.pkg"), pkg, 0o600); err != nil {
		t.Fatal(err)
	}

	files := &releaseFiles{src: "hugo.pkg", binaryPath: "usr/local/bin", binary: "hugo"}

	got, err := stageBinary(modePkg, workDir, files)
	if err != nil {
		t.Fatalf("stageBinary() error = %v", err)
	}

	if want := filepath.Join(workDir, "usr", "local", "bin", "hugo"); got != want {
		t.Fatalf("stageBinary() = %q, want %q", got, want)
	}

	content, err := os.ReadFile(got)
	if err != nil {
		t.Fatal(err)
	}

	if !bytes.Equal(content, binary) {
		t.Fatalf("staged content = %q, want %q", content, binary)
	}
}

func TestStageBinary_PkgMode_InvalidPackage_ReturnsError(t *testing.T) {
	workDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(workDir, "hugo.pkg"), []byte("not-a-pkg"), 0o600); err != nil {
		t.Fatal(err)
	}

	_, err := stageBinary(modePkg, workDir, &releaseFiles{src: "hugo.pkg", binary: "hugo"})
	if !errors.Is(err, utils.ErrInvalidPkg) {
		t.Fatalf("stageBinary() error = %v, want ErrInvalidPkg", err)
	}
}

func TestCheckPaths_UnsafePaths_ReturnError(t *testing.T) {
	tests := map[string]*releaseFiles{
		"src escapes":         {src: "../hugo.pkg", binary: "hugo"},
		"binary path escapes": {src: "hugo.pkg", binaryPath: "../../etc", binary: "hugo"},
		"absolute binary":     {src: "hugo.pkg", binary: "/usr/local/bin/hugo"},
	}

	for name, files := range tests {
		t.Run(name, func(t *testing.T) {
			if err := files.checkPaths(); !errors.Is(err, errUnsafePath) {
				t.Fatalf("checkPaths() error = %v, want errUnsafePath", err)
			}
		})
	}
}

func TestCheckPaths_LocalPaths_ReturnNil(t *testing.T) {
	files := &releaseFiles{src: "hugo.pkg", binaryPath: "usr/local/bin", binary: "hugo"}
	if err := files.checkPaths(); err != nil {
		t.Fatalf("checkPaths() error = %v, want nil", err)
	}
}

func TestStageBinary_UnknownMode_ReturnsError(t *testing.T) {
	_, err := stageBinary(releaseMode("dmg"), t.TempDir(), &releaseFiles{binary: "hugo"})
	if !errors.Is(err, errUnknownMode) {
		t.Fatalf("stageBinary() error = %v, want errUnknownMode", err)
	}
}
