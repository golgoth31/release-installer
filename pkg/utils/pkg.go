package utils

import (
	"bytes"
	"compress/gzip"
	"compress/zlib"
	"encoding/binary"
	"encoding/xml"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"path"
	"strconv"
	"strings"
)

const (
	xarMagic          = "xar!"
	xarHeaderMinSize  = 28
	odcMagic          = "070707"
	odcHeaderSize     = 76
	odcTrailerName    = "TRAILER!!!"
	gzipMagic1        = 0x1f
	gzipMagic2        = 0x8b
	pkgBinaryFileMode = 0o600
)

var (
	errInvalidPkg     = errors.New("invalid macos package")
	errPkgFileMissing = errors.New("file not found in macos package")
)

type xarHeader struct {
	Magic               [4]byte
	Size                uint16
	Version             uint16
	TOCCompressedLen    uint64
	TOCUncompressedLen  uint64
	ChecksumAlgorithmID uint32
}

type xarDocument struct {
	TOC xarTOC `xml:"toc"`
}

type xarTOC struct {
	Files []xarFile `xml:"file"`
}

type xarFile struct {
	Name  string    `xml:"name"`
	Data  *xarData  `xml:"data"`
	Files []xarFile `xml:"file"`
}

type xarData struct {
	Length int64 `xml:"length"`
	Offset int64 `xml:"offset"`
	Size   int64 `xml:"size"`
}

// ExtractPkgFile extracts a named file from a macOS flat package into destPath.
func ExtractPkgFile(pkgPath, fileName, destPath string) error {
	pkg, err := os.ReadFile(pkgPath)
	if err != nil {
		return fmt.Errorf("%w", err)
	}

	payload, err := readPkgPayload(pkg)
	if err != nil {
		return err
	}

	content, err := findCpioFile(payload, fileName)
	if err != nil {
		return err
	}

	if err = os.WriteFile(destPath, content, pkgBinaryFileMode); err != nil {
		return fmt.Errorf("%w", err)
	}

	return nil
}

func readPkgPayload(pkg []byte) ([]byte, error) {
	headerSize, tocLen, err := parseXarHeader(pkg)
	if err != nil {
		return nil, err
	}

	doc, err := readXarTOC(pkg, headerSize, tocLen)
	if err != nil {
		return nil, err
	}

	payloadMeta := findXarFile(doc.TOC.Files, "Payload")
	if payloadMeta == nil || payloadMeta.Data == nil {
		return nil, fmt.Errorf("%w: missing Payload", errInvalidPkg)
	}

	heapStart := headerSize + tocLen
	payloadStart := heapStart + int(payloadMeta.Data.Offset)
	payloadEnd := payloadStart + int(payloadMeta.Data.Length)
	if payloadStart < heapStart || payloadEnd > len(pkg) || payloadStart > payloadEnd {
		return nil, fmt.Errorf("%w: invalid Payload range", errInvalidPkg)
	}

	return decodePayload(pkg[payloadStart:payloadEnd])
}

func parseXarHeader(pkg []byte) (headerSize, tocLen int, err error) {
	var header xarHeader

	if len(pkg) < xarHeaderMinSize {
		return 0, 0, fmt.Errorf("%w: truncated header", errInvalidPkg)
	}

	if err = binary.Read(bytes.NewReader(pkg[:xarHeaderMinSize]), binary.BigEndian, &header); err != nil {
		return 0, 0, fmt.Errorf("%w: %w", errInvalidPkg, err)
	}

	if string(header.Magic[:]) != xarMagic {
		return 0, 0, fmt.Errorf("%w: bad magic", errInvalidPkg)
	}

	headerSize = int(header.Size)
	if headerSize < xarHeaderMinSize || len(pkg) < headerSize {
		return 0, 0, fmt.Errorf("%w: invalid header size", errInvalidPkg)
	}

	tocLen, err = uint64ToInt(header.TOCCompressedLen)
	if err != nil {
		return 0, 0, err
	}

	if headerSize+tocLen > len(pkg) {
		return 0, 0, fmt.Errorf("%w: truncated toc", errInvalidPkg)
	}

	return headerSize, tocLen, nil
}

func readXarTOC(pkg []byte, headerSize, tocLen int) (xarDocument, error) {
	var doc xarDocument

	tocReader, err := zlib.NewReader(bytes.NewReader(pkg[headerSize : headerSize+tocLen]))
	if err != nil {
		return doc, fmt.Errorf("%w: %w", errInvalidPkg, err)
	}
	defer tocReader.Close()

	tocBytes, err := io.ReadAll(tocReader)
	if err != nil {
		return doc, fmt.Errorf("%w: %w", errInvalidPkg, err)
	}

	if err = xml.Unmarshal(tocBytes, &doc); err != nil {
		return doc, fmt.Errorf("%w: %w", errInvalidPkg, err)
	}

	return doc, nil
}

func findXarFile(files []xarFile, name string) *xarFile {
	for i := range files {
		if files[i].Name == name {
			return &files[i]
		}

		if nested := findXarFile(files[i].Files, name); nested != nil {
			return nested
		}
	}

	return nil
}

func decodePayload(payload []byte) ([]byte, error) {
	if len(payload) >= 2 && payload[0] == gzipMagic1 && payload[1] == gzipMagic2 {
		reader, err := gzip.NewReader(bytes.NewReader(payload))
		if err != nil {
			return nil, fmt.Errorf("%w: %w", errInvalidPkg, err)
		}
		defer reader.Close()

		decoded, err := io.ReadAll(reader)
		if err != nil {
			return nil, fmt.Errorf("%w: %w", errInvalidPkg, err)
		}

		return decoded, nil
	}

	return payload, nil
}

func findCpioFile(archive []byte, fileName string) ([]byte, error) {
	offset := 0

	for offset+odcHeaderSize <= len(archive) {
		header := archive[offset : offset+odcHeaderSize]
		if string(header[:6]) != odcMagic {
			return nil, fmt.Errorf("%w: unsupported cpio format", errInvalidPkg)
		}

		nameSize, err := parseOctal(header[59:65])
		if err != nil {
			return nil, fmt.Errorf("%w: %w", errInvalidPkg, err)
		}

		fileSize, err := parseOctal(header[65:76])
		if err != nil {
			return nil, fmt.Errorf("%w: %w", errInvalidPkg, err)
		}

		nameStart := offset + odcHeaderSize
		nameEnd := nameStart + nameSize
		dataStart := nameEnd
		dataEnd := dataStart + fileSize
		if nameSize <= 0 || dataEnd > len(archive) {
			return nil, fmt.Errorf("%w: truncated cpio entry", errInvalidPkg)
		}

		entryName := strings.TrimRight(string(archive[nameStart:nameEnd]), "\x00")
		if entryName == odcTrailerName {
			break
		}

		if path.Base(entryName) == fileName {
			content := make([]byte, fileSize)
			copy(content, archive[dataStart:dataEnd])

			return content, nil
		}

		offset = dataEnd
	}

	return nil, fmt.Errorf("%w: %s", errPkgFileMissing, fileName)
}

func parseOctal(raw []byte) (int, error) {
	value, err := strconv.ParseInt(strings.TrimSpace(string(raw)), 8, 64)
	if err != nil {
		return 0, err
	}

	return int(value), nil
}

func uint64ToInt(value uint64) (int, error) {
	if value > uint64(math.MaxInt) {
		return 0, fmt.Errorf("%w: integer overflow", errInvalidPkg)
	}

	return int(value), nil
}
