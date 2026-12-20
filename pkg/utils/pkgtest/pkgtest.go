// Package pkgtest builds synthetic macOS flat packages (XAR containers holding
// gzip-compressed odc cpio payloads) for tests. It also exposes the low-level
// pieces (header, TOC, cpio entries) so tests can assemble malformed packages.
package pkgtest

import (
	"bytes"
	"compress/gzip"
	"compress/zlib"
	"encoding/binary"
	"fmt"
	"strconv"
	"strings"
	"testing"
)

// HeaderSize is the size of the fixed XAR header written by Header.
const HeaderSize = 28

const (
	modeRegular = 0o100755
	modeDir     = 0o040755
	modeSymlink = 0o120755
)

// Entry is one member of an odc cpio archive.
type Entry struct {
	Name    string
	Mode    int64
	Content []byte
}

// RegularFile returns an executable regular file entry.
func RegularFile(name string, content []byte) Entry {
	return Entry{Name: name, Mode: modeRegular, Content: content}
}

// Dir returns a directory entry.
func Dir(name string) Entry {
	return Entry{Name: name, Mode: modeDir}
}

// Symlink returns a symbolic link entry whose content is the link target.
func Symlink(name, target string) Entry {
	return Entry{Name: name, Mode: modeSymlink, Content: []byte(target)}
}

// ODC returns an odc cpio archive holding entries, followed by the trailer.
func ODC(entries ...Entry) []byte {
	var buf bytes.Buffer
	for _, entry := range entries {
		buf.Write(ODCHeader(entry.Mode, len(entry.Name)+1, int64(len(entry.Content))))
		buf.WriteString(entry.Name)
		buf.WriteByte(0)
		buf.Write(entry.Content)
	}

	buf.Write(ODCTrailer())

	return buf.Bytes()
}

// ODCTrailer returns the "TRAILER!!!" entry that ends an odc cpio archive.
func ODCTrailer() []byte {
	const trailer = "TRAILER!!!"

	return append(ODCHeader(0, len(trailer)+1, 0), append([]byte(trailer), 0)...)
}

// ODCHeader returns a 76-byte odc header. nameSize counts the trailing NUL.
func ODCHeader(mode int64, nameSize int, fileSize int64) []byte {
	return []byte("070707" +
		octal(0, 6) + // dev
		octal(0, 6) + // ino
		octal(mode, 6) +
		octal(0, 6) + // uid
		octal(0, 6) + // gid
		octal(1, 6) + // nlink
		octal(0, 6) + // rdev
		octal(0, 11) + // mtime
		octal(int64(nameSize), 6) +
		octal(fileSize, 11))
}

// ODCHeaderFields returns an odc header built from raw field strings, for
// malformed-input tests. nameSize must be 6 bytes and fileSize 11 bytes.
func ODCHeaderFields(magic, mode, nameSize, fileSize string) []byte {
	return []byte(magic +
		octal(0, 6) + octal(0, 6) + mode + octal(0, 6) + octal(0, 6) +
		octal(1, 6) + octal(0, 6) + octal(0, 11) + nameSize + fileSize)
}

// Gzip compresses in with gzip.
func Gzip(tb testing.TB, in []byte) []byte {
	tb.Helper()

	var buf bytes.Buffer
	w := gzip.NewWriter(&buf)
	if _, err := w.Write(in); err != nil {
		tb.Fatal(err)
	}
	if err := w.Close(); err != nil {
		tb.Fatal(err)
	}

	return buf.Bytes()
}

// Zlib compresses in with zlib, as XAR does for its TOC.
func Zlib(tb testing.TB, in []byte) []byte {
	tb.Helper()

	var buf bytes.Buffer
	w := zlib.NewWriter(&buf)
	if _, err := w.Write(in); err != nil {
		tb.Fatal(err)
	}
	if err := w.Close(); err != nil {
		tb.Fatal(err)
	}

	return buf.Bytes()
}

// Header returns a big-endian XAR header with the given size and TOC lengths.
func Header(size uint16, tocCompressedLen, tocUncompressedLen uint64) []byte {
	var buf bytes.Buffer
	buf.WriteString("xar!")
	// Writes to a bytes.Buffer cannot fail.
	_ = binary.Write(&buf, binary.BigEndian, size)
	_ = binary.Write(&buf, binary.BigEndian, uint16(1)) // version
	_ = binary.Write(&buf, binary.BigEndian, tocCompressedLen)
	_ = binary.Write(&buf, binary.BigEndian, tocUncompressedLen)
	_ = binary.Write(&buf, binary.BigEndian, uint32(0)) // checksum algorithm: none

	return buf.Bytes()
}

// TOC wraps file elements in a XAR table of contents document.
func TOC(files ...string) string {
	return `<?xml version="1.0" encoding="UTF-8"?><xar><toc>` + strings.Join(files, "") + `</toc></xar>`
}

// DataFile returns a TOC <file> element with a <data> section.
func DataFile(name string, offset, length int64, encoding string) string {
	return fmt.Sprintf(
		`<file><name>%s</name><type>file</type><data><encoding style=%q/>`+
			`<length>%d</length><offset>%d</offset><size>%d</size></data></file>`,
		name, encoding, length, offset, length,
	)
}

// dirFile returns a TOC <file> element of type directory holding children.
func dirFile(name string, children ...string) string {
	return fmt.Sprintf(`<file><name>%s</name><type>directory</type>%s</file>`, name, strings.Join(children, ""))
}

// Package assembles a XAR container from a TOC document and its heap.
func Package(tb testing.TB, toc string, heap []byte) []byte {
	tb.Helper()

	compressed := Zlib(tb, []byte(toc))

	var buf bytes.Buffer
	buf.Write(Header(HeaderSize, uint64(len(compressed)), uint64(len(toc))))
	buf.Write(compressed)
	buf.Write(heap)

	return buf.Bytes()
}

// FlatPackage returns a component package whose top-level Payload is payload.
func FlatPackage(tb testing.TB, payload []byte) []byte {
	tb.Helper()

	return Package(tb, TOC(DataFile("Payload", 0, int64(len(payload)), "application/octet-stream")), payload)
}

// DistributionPackage returns a product package holding one nested component
// package (component0.pkg, component1.pkg, ...) per payload.
func DistributionPackage(tb testing.TB, payloads ...[]byte) []byte {
	tb.Helper()

	var (
		heap  bytes.Buffer
		files []string
	)

	for i, payload := range payloads {
		files = append(files, dirFile(
			"component"+strconv.Itoa(i)+".pkg",
			DataFile("Payload", int64(heap.Len()), int64(len(payload)), "application/octet-stream"),
		))
		heap.Write(payload)
	}

	return Package(tb, TOC(files...), heap.Bytes())
}

func octal(value int64, width int) string {
	s := strconv.FormatInt(value, 8)
	for len(s) < width {
		s = "0" + s
	}

	return s
}
