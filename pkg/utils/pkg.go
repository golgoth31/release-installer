package utils

// A macOS flat package (.pkg) is a XAR container:
//
//	header (big-endian, at least 28 bytes) | zlib-compressed XML TOC | heap
//
// The TOC lists files; each file's <data> gives an offset relative to the
// start of the heap (the first byte after the compressed TOC), a stored
// length and an encoding. Component packages hold a top-level "Payload";
// distribution (product) packages nest one component per <file> element,
// each with its own "Payload". A Payload is an odc cpio archive, usually
// gzip-compressed, that holds the files to install.

import (
	"bufio"
	"bytes"
	"compress/bzip2"
	"compress/gzip"
	"compress/zlib"
	"encoding/binary"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"os"
	"path"
	"strconv"
	"strings"
)

const (
	xarMagic       = "xar!"
	xarPayloadName = "Payload"

	// XAR data encodings. XAR's "x-gzip" is a zlib stream, not gzip.
	xarEncodingNone  = "application/octet-stream"
	xarEncodingZlib  = "application/x-gzip"
	xarEncodingBzip2 = "application/x-bzip2"

	// The odc ("portable ASCII") cpio header is 76 bytes of ASCII octal fields:
	// magic(6) dev(6) ino(6) mode(6) uid(6) gid(6) nlink(6) rdev(6)
	// mtime(11) namesize(6) filesize(11). The name (namesize bytes, NUL
	// included) and the file data follow without padding.
	odcMagic         = "070707"
	odcHeaderSize    = 76
	odcModeStart     = 18
	odcModeEnd       = 24
	odcNameSizeStart = 59
	odcNameSizeEnd   = 65
	odcTrailerName   = "TRAILER!!!"

	cpioModeTypeMask = 0o170000
	cpioModeRegular  = 0o100000

	maxTOCSize        = 16 << 20 // decompressed TOC
	maxCpioNameSize   = 64 << 10
	maxPayloadSize    = 8 << 30 // decompressed bytes read from one Payload
	pkgBinaryFileMode = 0o750
)

// Leading bytes that identify how a Payload stream is compressed.
var (
	gzipMagic  = []byte{0x1f, 0x8b}
	bzip2Magic = []byte("BZh")
	xzMagic    = []byte{0xfd, '7', 'z', 'X', 'Z', 0x00}
	pbzxMagic  = []byte("pbzx")
	cpioPrefix = []byte("0707") // shared by odc (070707) and newc (070701/070702)
)

var (
	// ErrInvalidPkg is returned when a file is not a well-formed macOS flat package.
	ErrInvalidPkg = errors.New("invalid macos package")
	// ErrPkgFileMissing is returned when no Payload holds the requested file.
	ErrPkgFileMissing = errors.New("file not found in macos package")
	// ErrUnsupportedPkgEncoding is returned for well-formed packages that use a
	// compression or archive format this extractor does not handle.
	ErrUnsupportedPkgEncoding = errors.New("unsupported macos package encoding")
)

// xarHeader is the fixed start of a XAR file. Size is the full header length,
// which may exceed the fixed part; the compressed TOC starts at offset Size.
type xarHeader struct {
	Magic               [4]byte
	Size                uint16
	Version             uint16
	TOCCompressedLen    uint64
	TOCUncompressedLen  uint64
	ChecksumAlgorithmID uint32
}

type xarTOC struct {
	Files []xarFile `xml:"toc>file"`
}

type xarFile struct {
	Name  string    `xml:"name"`
	Data  *xarData  `xml:"data"`
	Files []xarFile `xml:"file"`
}

// xarData locates a file's stored bytes in the heap. Length is the stored
// (possibly encoded) size.
type xarData struct {
	Length   int64       `xml:"length"`
	Offset   int64       `xml:"offset"`
	Encoding xarEncoding `xml:"encoding"`
}

type xarEncoding struct {
	Style string `xml:"style,attr"`
}

// inHeap reports whether the data lies inside a heap of heapSize bytes.
// The comparisons are ordered so that no addition can overflow.
func (d *xarData) inHeap(heapSize int64) bool {
	return d.Offset >= 0 && d.Length >= 0 &&
		d.Offset <= heapSize && d.Length <= heapSize-d.Offset
}

// ExtractPkgFile writes the first regular file whose base name is fileName to
// destPath, with mode 0750. It searches every Payload of a macOS flat package
// in TOC order, so both component and distribution packages are supported.
// Directories, symlinks and other non-regular entries are skipped. Matching is
// on base name only: if the name occurs in several places, the first wins.
//
// Errors wrap ErrInvalidPkg for malformed input, ErrUnsupportedPkgEncoding for
// payloads compressed with xz or pbzx or archived as newc cpio, and
// ErrPkgFileMissing when no Payload holds the file.
func ExtractPkgFile(pkgPath, fileName, destPath string) error {
	pkg, err := os.Open(pkgPath)
	if err != nil {
		return fmt.Errorf("open macos package: %w", err)
	}
	defer closeQuietly(pkg)

	info, err := pkg.Stat()
	if err != nil {
		return fmt.Errorf("stat macos package: %w", err)
	}

	payloads, err := readPkgPayloads(pkg, info.Size())
	if err != nil {
		return fmt.Errorf("read macos package %s: %w", pkgPath, err)
	}

	for i := range payloads {
		found, err := extractFromPayload(pkg, &payloads[i], fileName, destPath)
		if err != nil {
			return fmt.Errorf("extract %s from %s: %w", fileName, pkgPath, err)
		}

		if found {
			return nil
		}
	}

	return fmt.Errorf("%w: %s (searched %d payloads in %s)", ErrPkgFileMissing, fileName, len(payloads), pkgPath)
}

// readPkgPayloads parses the XAR header and TOC and returns every Payload's data.
func readPkgPayloads(pkg io.ReaderAt, size int64) ([]xarData, error) {
	header, err := readXarHeader(pkg, size)
	if err != nil {
		return nil, err
	}

	tocStart := int64(header.Size)
	if header.TOCCompressedLen > uint64(size-tocStart) {
		return nil, fmt.Errorf("%w: truncated toc", ErrInvalidPkg)
	}

	tocLen := int64(header.TOCCompressedLen)

	toc, err := readXarTOC(io.NewSectionReader(pkg, tocStart, tocLen))
	if err != nil {
		return nil, err
	}

	payloads := collectPayloads(toc.Files, nil)
	if len(payloads) == 0 {
		return nil, fmt.Errorf("%w: missing Payload", ErrInvalidPkg)
	}

	heapStart := tocStart + tocLen
	for i := range payloads {
		if !payloads[i].inHeap(size - heapStart) {
			return nil, fmt.Errorf("%w: invalid Payload range", ErrInvalidPkg)
		}

		payloads[i].Offset += heapStart
	}

	return payloads, nil
}

func readXarHeader(pkg io.ReaderAt, size int64) (xarHeader, error) {
	var header xarHeader

	fixedSize := int64(binary.Size(header))
	if size < fixedSize {
		return header, fmt.Errorf("%w: truncated header", ErrInvalidPkg)
	}

	if err := binary.Read(io.NewSectionReader(pkg, 0, fixedSize), binary.BigEndian, &header); err != nil {
		return header, fmt.Errorf("%w: read header: %w", ErrInvalidPkg, err)
	}

	if string(header.Magic[:]) != xarMagic {
		return header, fmt.Errorf("%w: bad magic", ErrInvalidPkg)
	}

	if int64(header.Size) < fixedSize || int64(header.Size) > size {
		return header, fmt.Errorf("%w: invalid header size %d", ErrInvalidPkg, header.Size)
	}

	return header, nil
}

func readXarTOC(compressed io.Reader) (xarTOC, error) {
	var toc xarTOC

	reader, err := zlib.NewReader(compressed)
	if err != nil {
		return toc, fmt.Errorf("%w: open toc: %w", ErrInvalidPkg, err)
	}
	defer closeQuietly(reader)

	raw, err := io.ReadAll(io.LimitReader(reader, maxTOCSize+1))
	if err != nil {
		return toc, fmt.Errorf("%w: decompress toc: %w", ErrInvalidPkg, err)
	}

	if len(raw) > maxTOCSize {
		return toc, fmt.Errorf("%w: toc exceeds %d bytes", ErrInvalidPkg, maxTOCSize)
	}

	if err = xml.Unmarshal(raw, &toc); err != nil {
		return toc, fmt.Errorf("%w: parse toc: %w", ErrInvalidPkg, err)
	}

	return toc, nil
}

// collectPayloads appends, depth first in TOC order, the data of every file
// named Payload, at any depth.
func collectPayloads(files []xarFile, acc []xarData) []xarData {
	for i := range files {
		if files[i].Name == xarPayloadName && files[i].Data != nil {
			acc = append(acc, *files[i].Data)
		}

		acc = collectPayloads(files[i].Files, acc)
	}

	return acc
}

// extractFromPayload decodes one Payload and writes fileName to destPath if
// the payload holds it. found reports whether the file was written.
func extractFromPayload(pkg io.ReaderAt, data *xarData, fileName, destPath string) (bool, error) {
	stored := io.NewSectionReader(pkg, data.Offset, data.Length)

	decoded, err := decodeXarData(stored, data.Encoding.Style)
	if err != nil {
		return false, err
	}

	archive, closer, err := decompressPayload(decoded)
	if err != nil {
		return false, err
	}
	defer closeQuietly(closer)

	capped := &cappedReader{r: archive, remaining: maxPayloadSize}

	return extractCpioFile(capped, fileName, destPath)
}

// decodeXarData undoes the XAR-level encoding of a file's stored bytes.
func decodeXarData(stored io.Reader, style string) (io.Reader, error) {
	switch style {
	case "", xarEncodingNone:
		return stored, nil
	case xarEncodingZlib:
		reader, err := zlib.NewReader(stored)
		if err != nil {
			return nil, fmt.Errorf("%w: open zlib Payload: %w", ErrInvalidPkg, err)
		}

		return reader, nil
	case xarEncodingBzip2:
		return bzip2.NewReader(stored), nil
	default:
		return nil, fmt.Errorf("%w: Payload xar encoding %q", ErrUnsupportedPkgEncoding, style)
	}
}

// decompressPayload detects the Payload compression from its leading bytes
// and returns the odc cpio stream. The closer releases the decompressor.
func decompressPayload(payload io.Reader) (io.Reader, io.Closer, error) {
	buffered := bufio.NewReader(payload)

	magic, err := buffered.Peek(len(xzMagic))
	if err != nil && !errors.Is(err, io.EOF) {
		return nil, nil, fmt.Errorf("%w: read Payload: %w", ErrInvalidPkg, err)
	}

	switch {
	case bytes.HasPrefix(magic, gzipMagic):
		reader, err := gzip.NewReader(buffered)
		if err != nil {
			return nil, nil, fmt.Errorf("%w: open gzip Payload: %w", ErrInvalidPkg, err)
		}

		return reader, reader, nil
	case bytes.HasPrefix(magic, bzip2Magic):
		reader := bzip2.NewReader(buffered)

		return reader, io.NopCloser(reader), nil
	case bytes.HasPrefix(magic, []byte(odcMagic)):
		return buffered, io.NopCloser(buffered), nil
	case bytes.HasPrefix(magic, pbzxMagic):
		return nil, nil, fmt.Errorf("%w: pbzx-compressed Payload", ErrUnsupportedPkgEncoding)
	case bytes.HasPrefix(magic, xzMagic):
		return nil, nil, fmt.Errorf("%w: xz-compressed Payload", ErrUnsupportedPkgEncoding)
	case bytes.HasPrefix(magic, cpioPrefix):
		return nil, nil, fmt.Errorf("%w: cpio format %q (only odc is supported)", ErrUnsupportedPkgEncoding, magic)
	default:
		return nil, nil, fmt.Errorf("%w: unrecognized Payload format", ErrInvalidPkg)
	}
}

// odcEntry is the part of an odc cpio header the extractor uses.
type odcEntry struct {
	mode     int64
	nameSize int64
	fileSize int64
}

func (e odcEntry) isRegular() bool {
	return e.mode&cpioModeTypeMask == cpioModeRegular
}

func parseODCHeader(header []byte) (odcEntry, error) {
	var (
		entry odcEntry
		err   error
	)

	if string(header[:len(odcMagic)]) != odcMagic {
		return entry, fmt.Errorf("%w: bad cpio magic %q", ErrInvalidPkg, header[:len(odcMagic)])
	}

	if entry.mode, err = parseOctal("mode", header[odcModeStart:odcModeEnd]); err != nil {
		return entry, err
	}

	if entry.nameSize, err = parseOctal("namesize", header[odcNameSizeStart:odcNameSizeEnd]); err != nil {
		return entry, err
	}

	if entry.fileSize, err = parseOctal("filesize", header[odcNameSizeEnd:odcHeaderSize]); err != nil {
		return entry, err
	}

	if entry.nameSize == 0 || entry.nameSize > maxCpioNameSize {
		return entry, fmt.Errorf("%w: cpio name size %d", ErrInvalidPkg, entry.nameSize)
	}

	return entry, nil
}

// extractCpioFile streams an odc cpio archive. Each entry consumes at least
// one header plus its name, so the loop always advances and ends at the
// trailer or at the first read error.
func extractCpioFile(archive io.Reader, fileName, destPath string) (bool, error) {
	header := make([]byte, odcHeaderSize)

	for {
		if _, err := io.ReadFull(archive, header); err != nil {
			if errors.Is(err, io.EOF) {
				return false, fmt.Errorf("%w: cpio archive has no trailer", ErrInvalidPkg)
			}

			return false, fmt.Errorf("%w: read cpio header: %w", ErrInvalidPkg, err)
		}

		entry, err := parseODCHeader(header)
		if err != nil {
			return false, err
		}

		rawName := make([]byte, entry.nameSize)
		if _, err = io.ReadFull(archive, rawName); err != nil {
			return false, fmt.Errorf("%w: read cpio name: %w", ErrInvalidPkg, err)
		}

		entryName := strings.TrimRight(string(rawName), "\x00")
		if entryName == odcTrailerName {
			return false, nil
		}

		if entry.isRegular() && path.Base(entryName) == fileName {
			return true, writeCpioData(archive, entry.fileSize, destPath)
		}

		if _, err = io.CopyN(io.Discard, archive, entry.fileSize); err != nil {
			return false, fmt.Errorf("%w: read cpio data of %s: %w", ErrInvalidPkg, entryName, err)
		}
	}
}

// writeCpioData copies size bytes to destPath. A partial file is removed.
func writeCpioData(archive io.Reader, size int64, destPath string) error {
	out, err := os.OpenFile(destPath, os.O_WRONLY|os.O_CREATE|os.O_TRUNC, pkgBinaryFileMode)
	if err != nil {
		return fmt.Errorf("create %s: %w", destPath, err)
	}

	_, copyErr := io.CopyN(out, archive, size)
	if copyErr != nil {
		copyErr = fmt.Errorf("%w: read cpio data: %w", ErrInvalidPkg, copyErr)
	}

	if err = errors.Join(copyErr, out.Close()); err == nil {
		err = os.Chmod(destPath, pkgBinaryFileMode)
	}

	if err != nil {
		return errors.Join(err, removeIfExists(destPath))
	}

	return nil
}

func removeIfExists(name string) error {
	if err := os.Remove(name); err != nil && !errors.Is(err, os.ErrNotExist) {
		return fmt.Errorf("remove partial file: %w", err)
	}

	return nil
}

// cappedReader fails once more than remaining bytes are read, which bounds the
// work done on a decompression bomb.
type cappedReader struct {
	r         io.Reader
	remaining int64
}

func (c *cappedReader) Read(p []byte) (int, error) {
	if c.remaining <= 0 {
		return 0, fmt.Errorf("%w: Payload exceeds %d bytes", ErrInvalidPkg, int64(maxPayloadSize))
	}

	if int64(len(p)) > c.remaining {
		p = p[:c.remaining]
	}

	n, err := c.r.Read(p)
	c.remaining -= int64(n)

	return n, err
}

// closeQuietly closes readers whose Close error carries no information:
// read-only files and decompressors whose data was already checked or was
// deliberately not read to the end.
// parseOctal parses an odc header field. Fields are unsigned, so a sign is
// rejected; padding spaces and NULs are trimmed.
func parseOctal(field string, raw []byte) (int64, error) {
	value, err := strconv.ParseUint(strings.Trim(string(raw), " \x00"), 8, 63)
	if err != nil {
		return 0, fmt.Errorf("%w: cpio %s field %q: %w", ErrInvalidPkg, field, raw, err)
	}

	return int64(value), nil
}

// closeQuietly closes readers whose Close error carries no information:
// read-only files and decompressors whose data was already checked or was
// deliberately not read to the end.
func closeQuietly(c io.Closer) {
	_ = c.Close()
}
