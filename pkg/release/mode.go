package release

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/golgoth31/release-installer/pkg/utils"
)

var errUnsafePath = errors.New("path must stay inside the download directory")

// releaseMode tells how the downloaded release file holds the binary.
type releaseMode string

const (
	// modeFile: the downloaded file is the binary itself.
	modeFile releaseMode = "file"
	// modeArchive: go-getter unpacks the downloaded archive.
	modeArchive releaseMode = "archive"
	// modePkg: the download is a macOS flat package; the binary is extracted
	// from its Payload.
	modePkg releaseMode = "pkg"
)

// parseReleaseMode validates a (templated) mode string. Surrounding spaces,
// which multi-line templates often leave, are ignored.
func parseReleaseMode(raw string) (releaseMode, error) {
	switch mode := releaseMode(strings.TrimSpace(raw)); mode {
	case modeFile, modeArchive, modePkg:
		return mode, nil
	default:
		return "", fmt.Errorf("%w: %q", errUnknownMode, raw)
	}
}

// releaseFiles holds the templated names of a release's downloadable files.
type releaseFiles struct {
	url          string
	src          string
	checksumURL  string
	checksumFile string
	binaryPath   string
	binary       string
	mode         string
}

// checkPaths rejects templated names that would escape the download directory.
func (files *releaseFiles) checkPaths() error {
	for _, name := range []string{files.src, files.binaryPath, files.binary} {
		if name != "" && !filepath.IsLocal(name) {
			return fmt.Errorf("%w: %q", errUnsafePath, name)
		}
	}

	return nil
}

// stageBinary prepares the binary inside workDir, where the release file was
// downloaded (and unpacked, in archive mode), and returns its path. files
// must have passed checkPaths.
func stageBinary(mode releaseMode, workDir string, files *releaseFiles) (string, error) {
	switch mode {
	case modeFile:
		return filepath.Join(workDir, files.binaryPath, files.src), nil
	case modeArchive:
		return filepath.Join(workDir, files.binaryPath, files.binary), nil
	case modePkg:
		dest := filepath.Join(workDir, files.binaryPath, files.binary)
		if err := os.MkdirAll(filepath.Dir(dest), dirPerms); err != nil {
			return "", fmt.Errorf("create extract directory: %w", err)
		}

		if err := utils.ExtractPkgFile(filepath.Join(workDir, files.src), files.binary, dest); err != nil {
			return "", err
		}

		return dest, nil
	default:
		return "", fmt.Errorf("%w: %q", errUnknownMode, mode)
	}
}
