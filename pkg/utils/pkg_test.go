package utils_test

import (
	"archive/zip"
	"bytes"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/golgoth31/release-installer/pkg/utils"
	"github.com/golgoth31/release-installer/pkg/utils/pkgtest"
)

const extractTimeout = 5 * time.Second

func TestExtractPkgFile_ValidPackages_WriteNamedBinary(t *testing.T) {
	binary := []byte("hugo-binary")
	cpio := pkgtest.ODC(pkgtest.RegularFile("./usr/local/bin/hugo", binary))

	tests := []struct {
		name string
		pkg  func(t *testing.T) []byte
	}{
		{
			name: "gzip payload",
			pkg: func(t *testing.T) []byte {
				return pkgtest.FlatPackage(t, pkgtest.Gzip(t, cpio))
			},
		},
		{
			name: "raw cpio payload",
			pkg: func(t *testing.T) []byte {
				return pkgtest.FlatPackage(t, cpio)
			},
		},
		{
			name: "xar zlib encoded payload",
			pkg: func(t *testing.T) []byte {
				stored := pkgtest.Zlib(t, cpio)
				toc := pkgtest.TOC(pkgtest.DataFile("Payload", 0, int64(len(stored)), "application/x-gzip"))

				return pkgtest.Package(t, toc, stored)
			},
		},
		{
			name: "directory with the same name comes first",
			pkg: func(t *testing.T) []byte {
				return pkgtest.FlatPackage(t, pkgtest.Gzip(t, pkgtest.ODC(
					pkgtest.Dir("./usr/local/share/hugo"),
					pkgtest.RegularFile("./usr/local/bin/hugo", binary),
				)))
			},
		},
		{
			name: "symlink with the same name comes first",
			pkg: func(t *testing.T) []byte {
				return pkgtest.FlatPackage(t, pkgtest.Gzip(t, pkgtest.ODC(
					pkgtest.Symlink("./usr/bin/hugo", "../local/bin/hugo"),
					pkgtest.RegularFile("./usr/local/bin/hugo", binary),
				)))
			},
		},
		{
			name: "binary in the second component of a distribution",
			pkg: func(t *testing.T) []byte {
				other := pkgtest.Gzip(t, pkgtest.ODC(pkgtest.RegularFile("./usr/local/bin/other", []byte("x"))))

				return pkgtest.DistributionPackage(t, other, pkgtest.Gzip(t, cpio))
			},
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			destPath, err := extract(t, tt.pkg(t), "hugo")
			if err != nil {
				t.Fatalf("ExtractPkgFile() error = %v", err)
			}

			assertBinary(t, destPath, binary)
		})
	}
}

func TestExtractPkgFile_MissingBinary_ReturnsErrPkgFileMissing(t *testing.T) {
	first := pkgtest.Gzip(t, pkgtest.ODC(pkgtest.RegularFile("./a", []byte("a"))))
	second := pkgtest.Gzip(t, pkgtest.ODC(pkgtest.Dir("./usr/local/bin/hugo")))

	_, err := extract(t, pkgtest.DistributionPackage(t, first, second), "hugo")
	if !errors.Is(err, utils.ErrPkgFileMissing) {
		t.Fatalf("ExtractPkgFile() error = %v, want ErrPkgFileMissing", err)
	}

	if !strings.Contains(err.Error(), "searched 2 payloads") {
		t.Fatalf("ExtractPkgFile() error = %q, want the payload count", err)
	}
}

func TestExtractPkgFile_MalformedInput_ReturnsError(t *testing.T) {
	const regular = "100755"

	hugoName := []byte("hugo\x00")
	validTOC := pkgtest.Zlib(t, []byte(pkgtest.TOC(pkgtest.DataFile("Payload", 0, 1, "application/octet-stream"))))

	tests := []struct {
		name string
		pkg  func(t *testing.T) []byte
		want error
	}{
		{name: "not a package", pkg: raw([]byte("not-a-pkg")), want: utils.ErrInvalidPkg},
		{name: "zip archive", pkg: zipArchive, want: utils.ErrInvalidPkg},
		{name: "truncated header", pkg: raw([]byte("xar!")), want: utils.ErrInvalidPkg},
		{
			name: "header size below fixed size",
			pkg:  raw(append(pkgtest.Header(10, 0, 0), make([]byte, 64)...)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "header size past end of file",
			pkg:  raw(pkgtest.Header(500, 0, 0)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "toc length overflows int",
			pkg:  raw(append(pkgtest.Header(pkgtest.HeaderSize, 1<<63+5, 0), validTOC...)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "toc length past end of file",
			pkg:  raw(append(pkgtest.Header(pkgtest.HeaderSize, 1000, 0), validTOC...)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "toc not zlib",
			pkg:  raw(append(pkgtest.Header(pkgtest.HeaderSize, 4, 4), []byte("abcd")...)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "toc too large",
			pkg: func(t *testing.T) []byte {
				return pkgtest.Package(t, pkgtest.TOC(strings.Repeat(" ", 16<<20)), nil)
			},
			want: utils.ErrInvalidPkg,
		},
		{name: "toc bad xml", pkg: withTOC("<xar><toc><file>", nil), want: utils.ErrInvalidPkg},
		{
			name: "toc without Payload",
			pkg:  withTOC(pkgtest.TOC(pkgtest.DataFile("Bom", 0, 1, "application/octet-stream")), []byte("x")),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "Payload without data",
			pkg:  withTOC(pkgtest.TOC(`<file><name>Payload</name></file>`), nil),
			want: utils.ErrInvalidPkg,
		},
		{name: "Payload negative offset", pkg: payloadAt(-1, 1, 10), want: utils.ErrInvalidPkg},
		{name: "Payload negative length", pkg: payloadAt(0, -1, 10), want: utils.ErrInvalidPkg},
		{name: "Payload past end of heap", pkg: payloadAt(0, 100, 10), want: utils.ErrInvalidPkg},
		{name: "Payload huge offset", pkg: payloadAt(1<<62, 1<<62, 10), want: utils.ErrInvalidPkg},
		{name: "empty Payload", pkg: payloadAt(0, 0, 0), want: utils.ErrInvalidPkg},
		{
			name: "unsupported xar encoding",
			pkg:  withTOC(pkgtest.TOC(pkgtest.DataFile("Payload", 0, 1, "application/x-lzma")), []byte("x")),
			want: utils.ErrUnsupportedPkgEncoding,
		},
		{name: "unrecognized Payload", pkg: flat([]byte("hello world")), want: utils.ErrInvalidPkg},
		{name: "corrupt gzip", pkg: flat([]byte{0x1f, 0x8b, 0x08, 0, 'g', 'a', 'r', 'b', 'a', 'g', 'e'}), want: utils.ErrInvalidPkg},
		{name: "xz Payload", pkg: flat([]byte{0xfd, '7', 'z', 'X', 'Z', 0, 1, 2}), want: utils.ErrUnsupportedPkgEncoding},
		{name: "pbzx Payload", pkg: flat([]byte("pbzx\x00\x00\x00\x00")), want: utils.ErrUnsupportedPkgEncoding},
		{name: "newc cpio Payload", pkg: flat([]byte("070701" + strings.Repeat("0", 104))), want: utils.ErrUnsupportedPkgEncoding},
		{
			name: "negative file size on the matching entry",
			pkg:  flat(cpioEntry(pkgtest.ODCHeaderFields("070707", regular, "000005", "-0000000001"), hugoName)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "negative file size that would rewind the offset",
			pkg:  flat(cpioEntry(pkgtest.ODCHeaderFields("070707", regular, "000006", "-0000000122"), []byte("other\x00"))),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "file size past end of archive",
			pkg:  flat(cpioEntry(pkgtest.ODCHeader(0o100755, len(hugoName), 100), hugoName, []byte("abc"))),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "zero name size",
			pkg:  flat(cpioEntry(pkgtest.ODCHeader(0o100755, 0, 0), pkgtest.ODCTrailer())),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "non-octal size field",
			pkg:  flat(cpioEntry(pkgtest.ODCHeaderFields("070707", regular, "00000x", "00000000000"), hugoName)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "name past end of archive",
			pkg:  flat(cpioEntry(pkgtest.ODCHeader(0o100755, 50, 0), hugoName)),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "archive without trailer",
			pkg:  flat(cpioEntry(pkgtest.ODCHeader(0o100755, 6, 1), []byte("other\x00x"))),
			want: utils.ErrInvalidPkg,
		},
		{
			name: "truncated header",
			pkg:  flat(cpioEntry(pkgtest.ODCHeader(0o100755, 6, 1), []byte("other\x00x"), []byte("070707000"))),
			want: utils.ErrInvalidPkg,
		},
	}

	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			destPath, err := extract(t, tt.pkg(t), "hugo")
			if !errors.Is(err, tt.want) {
				t.Fatalf("ExtractPkgFile() error = %v, want %v", err, tt.want)
			}

			if _, statErr := os.Stat(destPath); !errors.Is(statErr, os.ErrNotExist) {
				t.Fatalf("destination exists after error (stat error = %v)", statErr)
			}
		})
	}
}

func TestExtractPkgFile_WritesExecutableMode(t *testing.T) {
	pkg := pkgtest.FlatPackage(t, pkgtest.Gzip(t, pkgtest.ODC(pkgtest.RegularFile("hugo", []byte("x")))))

	destPath, err := extract(t, pkg, "hugo")
	if err != nil {
		t.Fatal(err)
	}

	info, err := os.Stat(destPath)
	if err != nil {
		t.Fatal(err)
	}

	if got := info.Mode().Perm(); got != 0o750 {
		t.Fatalf("mode = %o, want 750", got)
	}
}

func TestExtractPkgFile_MissingPackage_ReturnsNotExist(t *testing.T) {
	dir := t.TempDir()

	err := utils.ExtractPkgFile(filepath.Join(dir, "missing.pkg"), "hugo", filepath.Join(dir, "hugo"))
	if !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("ExtractPkgFile() error = %v, want os.ErrNotExist", err)
	}
}

func TestExtractPkgFile_UnwritableDestination_ReturnsError(t *testing.T) {
	dir := t.TempDir()
	pkgPath := filepath.Join(dir, "hugo.pkg")
	pkg := pkgtest.FlatPackage(t, pkgtest.Gzip(t, pkgtest.ODC(pkgtest.RegularFile("hugo", []byte("x")))))

	if err := os.WriteFile(pkgPath, pkg, 0o600); err != nil {
		t.Fatal(err)
	}

	err := utils.ExtractPkgFile(pkgPath, "hugo", filepath.Join(dir, "missing-dir", "hugo"))
	if err == nil || errors.Is(err, utils.ErrInvalidPkg) {
		t.Fatalf("ExtractPkgFile() error = %v, want a write error", err)
	}
}

// TestExtractPkgFile_PkgbuildPackages checks packages made by Apple's own
// tools. The fixtures are built at test time, so the test only runs on macOS.
func TestExtractPkgFile_PkgbuildPackages(t *testing.T) {
	if _, err := exec.LookPath("pkgbuild"); err != nil {
		t.Skip("pkgbuild is not available")
	}

	dir := t.TempDir()
	root := filepath.Join(dir, "root")
	binary := []byte("#!/bin/sh\necho hello\n")

	// A directory named like the binary comes before it in the payload.
	mustMkdir(t, filepath.Join(root, "usr", "local", "share", "hello"))
	mustMkdir(t, filepath.Join(root, "usr", "local", "bin"))
	if err := os.WriteFile(filepath.Join(root, "usr", "local", "bin", "hello"), binary, 0o755); err != nil {
		t.Fatal(err)
	}

	component := filepath.Join(dir, "hello.pkg")
	run(t, "pkgbuild", "--root", root, "--identifier", "test.hello", "--version", "1", "--install-location", "/", component)

	packages := map[string]string{"component": component}
	if _, err := exec.LookPath("productbuild"); err == nil {
		distribution := filepath.Join(dir, "dist.pkg")
		run(t, "productbuild", "--package", component, distribution)
		packages["distribution"] = distribution
	}

	for name, pkgPath := range packages {
		t.Run(name, func(t *testing.T) {
			destPath := filepath.Join(t.TempDir(), "hello")
			if err := utils.ExtractPkgFile(pkgPath, "hello", destPath); err != nil {
				t.Fatalf("ExtractPkgFile() error = %v", err)
			}

			assertBinary(t, destPath, binary)
		})
	}
}

func TestExtractPkgFile_RealHugoPackage_ExtractsBinary(t *testing.T) {
	pkgPath := os.Getenv("HUGO_PKG_FIXTURE")
	if pkgPath == "" {
		t.Skip("HUGO_PKG_FIXTURE is not set")
	}

	destPath := filepath.Join(t.TempDir(), "hugo")
	if err := utils.ExtractPkgFile(pkgPath, "hugo", destPath); err != nil {
		t.Fatalf("ExtractPkgFile() error = %v", err)
	}

	info, err := os.Stat(destPath)
	if err != nil {
		t.Fatal(err)
	}
	if info.Size() == 0 {
		t.Fatal("extracted hugo binary is empty")
	}
}

// extract writes pkg to a temporary file and extracts fileName from it. A
// panic or a hang fails the test instead of crashing or stalling the run.
func extract(t *testing.T, pkg []byte, fileName string) (string, error) {
	t.Helper()

	dir := t.TempDir()
	pkgPath := filepath.Join(dir, "test.pkg")
	destPath := filepath.Join(dir, fileName)

	if err := os.WriteFile(pkgPath, pkg, 0o600); err != nil {
		t.Fatal(err)
	}

	type result struct {
		err      error
		panicked any
	}

	done := make(chan result, 1)

	go func() {
		defer func() {
			if r := recover(); r != nil {
				done <- result{panicked: r}
			}
		}()

		done <- result{err: utils.ExtractPkgFile(pkgPath, fileName, destPath)}
	}()

	select {
	case res := <-done:
		if res.panicked != nil {
			t.Fatalf("ExtractPkgFile() panicked: %v", res.panicked)
		}

		return destPath, res.err
	case <-time.After(extractTimeout):
		t.Fatalf("ExtractPkgFile() did not return within %s", extractTimeout)

		return "", nil
	}
}

func assertBinary(t *testing.T, path string, want []byte) {
	t.Helper()

	got, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}

	if !bytes.Equal(got, want) {
		t.Fatalf("extracted content = %q, want %q", got, want)
	}
}

func raw(pkg []byte) func(*testing.T) []byte {
	return func(*testing.T) []byte { return pkg }
}

func withTOC(toc string, heap []byte) func(*testing.T) []byte {
	return func(t *testing.T) []byte { return pkgtest.Package(t, toc, heap) }
}

func flat(payload []byte) func(*testing.T) []byte {
	return func(t *testing.T) []byte { return pkgtest.FlatPackage(t, payload) }
}

func payloadAt(offset, length int64, heapSize int) func(*testing.T) []byte {
	return withTOC(
		pkgtest.TOC(pkgtest.DataFile("Payload", offset, length, "application/octet-stream")),
		bytes.Repeat([]byte("0"), heapSize),
	)
}

func cpioEntry(parts ...[]byte) []byte {
	return bytes.Join(parts, nil)
}

func zipArchive(t *testing.T) []byte {
	var buf bytes.Buffer
	zw := zip.NewWriter(&buf)

	w, err := zw.Create("hugo")
	if err != nil {
		t.Fatal(err)
	}

	if _, err = w.Write([]byte("hugo-binary")); err != nil {
		t.Fatal(err)
	}

	if err = zw.Close(); err != nil {
		t.Fatal(err)
	}

	return buf.Bytes()
}

func mustMkdir(t *testing.T, dir string) {
	t.Helper()

	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
}

func run(t *testing.T, name string, args ...string) {
	t.Helper()

	if out, err := exec.Command(name, args...).CombinedOutput(); err != nil {
		t.Fatal(fmt.Errorf("%s: %w\n%s", name, err, out))
	}
}
