package utils_test

import (
	"archive/zip"
	"bytes"
	"compress/gzip"
	"compress/zlib"
	"encoding/binary"
	"os"
	"path/filepath"
	"testing"

	"github.com/golgoth31/release-installer/pkg/utils"
)

func TestExtractPkgFile_ValidPackage_WritesNamedBinary(t *testing.T) {
	dir := t.TempDir()
	pkgPath := filepath.Join(dir, "hugo.pkg")
	destPath := filepath.Join(dir, "hugo")
	payload := []byte("hugo-binary")

	if err := os.WriteFile(pkgPath, buildTestPkg(t, "hugo", payload), 0o600); err != nil {
		t.Fatal(err)
	}

	if err := utils.ExtractPkgFile(pkgPath, "hugo", destPath); err != nil {
		t.Fatalf("ExtractPkgFile() error = %v", err)
	}

	got, err := os.ReadFile(destPath)
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(got, payload) {
		t.Fatalf("extracted content = %q, want %q", got, payload)
	}
}

func TestExtractPkgFile_MissingBinary_ReturnsError(t *testing.T) {
	dir := t.TempDir()
	pkgPath := filepath.Join(dir, "hugo.pkg")
	destPath := filepath.Join(dir, "hugo")

	if err := os.WriteFile(pkgPath, buildTestPkg(t, "other", []byte("x")), 0o600); err != nil {
		t.Fatal(err)
	}

	if err := utils.ExtractPkgFile(pkgPath, "hugo", destPath); err == nil {
		t.Fatal("ExtractPkgFile() error = nil, want missing binary error")
	}
}

func TestExtractPkgFile_NotPackage_ReturnsError(t *testing.T) {
	dir := t.TempDir()
	pkgPath := filepath.Join(dir, "hugo.pkg")
	destPath := filepath.Join(dir, "hugo")

	if err := os.WriteFile(pkgPath, []byte("not-a-pkg"), 0o600); err != nil {
		t.Fatal(err)
	}

	if err := utils.ExtractPkgFile(pkgPath, "hugo", destPath); err == nil {
		t.Fatal("ExtractPkgFile() error = nil, want invalid package error")
	}
}

func TestExtractPkgFile_ZipArchive_ReturnsError(t *testing.T) {
	dir := t.TempDir()
	pkgPath := filepath.Join(dir, "hugo.zip")
	destPath := filepath.Join(dir, "hugo")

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
	if err = os.WriteFile(pkgPath, buf.Bytes(), 0o600); err != nil {
		t.Fatal(err)
	}

	if err = utils.ExtractPkgFile(pkgPath, "hugo", destPath); err == nil {
		t.Fatal("ExtractPkgFile() error = nil, want invalid package error")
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

func buildTestPkg(t *testing.T, name string, content []byte) []byte {
	t.Helper()

	payload := gzipBytes(t, odcCpio(name, content))
	toc := `<?xml version="1.0" encoding="UTF-8"?>
<xar>
 <toc>
  <file id="1">
   <data>
    <encoding style="application/octet-stream"/>
    <length>` + itoa(len(payload)) + `</length>
    <offset>0</offset>
    <size>` + itoa(len(payload)) + `</size>
   </data>
   <name>Payload</name>
   <type>file</type>
  </file>
 </toc>
</xar>`

	compressedTOC := zlibBytes(t, []byte(toc))

	var header bytes.Buffer
	header.WriteString("xar!")
	if err := binary.Write(&header, binary.BigEndian, uint16(28)); err != nil {
		t.Fatal(err)
	}
	if err := binary.Write(&header, binary.BigEndian, uint16(1)); err != nil {
		t.Fatal(err)
	}
	if err := binary.Write(&header, binary.BigEndian, uint64(len(compressedTOC))); err != nil {
		t.Fatal(err)
	}
	if err := binary.Write(&header, binary.BigEndian, uint64(len(toc))); err != nil {
		t.Fatal(err)
	}
	if err := binary.Write(&header, binary.BigEndian, uint32(0)); err != nil {
		t.Fatal(err)
	}

	var pkg bytes.Buffer
	pkg.Write(header.Bytes())
	pkg.Write(compressedTOC)
	pkg.Write(payload)

	return pkg.Bytes()
}

func gzipBytes(t *testing.T, in []byte) []byte {
	t.Helper()

	var buf bytes.Buffer
	w := gzip.NewWriter(&buf)
	if _, err := w.Write(in); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}

	return buf.Bytes()
}

func zlibBytes(t *testing.T, in []byte) []byte {
	t.Helper()

	var buf bytes.Buffer
	w := zlib.NewWriter(&buf)
	if _, err := w.Write(in); err != nil {
		t.Fatal(err)
	}
	if err := w.Close(); err != nil {
		t.Fatal(err)
	}

	return buf.Bytes()
}

func odcCpio(name string, content []byte) []byte {
	var buf bytes.Buffer
	writeODCEntry(&buf, name, content)
	writeODCEntry(&buf, "TRAILER!!!", nil)

	return buf.Bytes()
}

func writeODCEntry(buf *bytes.Buffer, name string, content []byte) {
	nameBytes := append([]byte(name), 0)
	header := "070707" +
		octal(0, 6) +
		octal(0, 6) +
		octal(0, 6) +
		octal(0, 6) +
		octal(0, 6) +
		octal(1, 6) +
		octal(0, 6) +
		octal(0, 11) +
		octal(len(nameBytes), 6) +
		octal(len(content), 11)
	buf.WriteString(header)
	buf.Write(nameBytes)
	buf.Write(content)
}

func octal(value, width int) string {
	s := "0"
	if value > 0 {
		s = ""
		for value > 0 {
			s = string(rune('0'+value%8)) + s
			value /= 8
		}
	}
	for len(s) < width {
		s = "0" + s
	}

	return s
}

func itoa(value int) string {
	if value == 0 {
		return "0"
	}

	s := ""
	for value > 0 {
		s = string(rune('0'+value%10)) + s
		value /= 10
	}

	return s
}
