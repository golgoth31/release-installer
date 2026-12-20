// Package release ...
package release

import (
	"errors"
	"fmt"
	"os"
	"strings"

	logger "github.com/golgoth31/release-installer/pkg/log"
	"github.com/golgoth31/release-installer/pkg/output"
	"github.com/golgoth31/release-installer/pkg/reference"
	"github.com/golgoth31/release-installer/pkg/utils"
	"github.com/mitchellh/go-homedir"
)

var (
	referenceData   *reference.Reference
	out             = output.New()
	errUnknownMode  = errors.New("unknown release mode")
	errUnknownArch  = errors.New("unknown arch")
	errUnknownOs    = errors.New("unknown os")
	errUnknownField = errors.New("unknown field")
)

const (
	dirPerms  os.FileMode = 0750
	filePerms os.FileMode = 0600
)

// setRealValues extract the arch name as given by the reference into standard one
func (r *Release) setRealValues(field string) (string, error) {
	switch field {
	case "Arch":
		switch strings.ToLower(r.Rel.Spec.GetArch()) {
		case "amd64":
			return referenceData.Ref.Spec.Available.Arch.GetAmd64(), nil
		case "arm64":
			return referenceData.Ref.Spec.Available.Arch.GetArm64(), nil
		case "arm":
			return referenceData.Ref.Spec.Available.Arch.GetArm(), nil
		case "386":
			return referenceData.Ref.Spec.Available.Arch.GetI386(), nil
		default:
			logger.StdLog.Debug().Msgf("Release install file: %s", r.VersionFile)

			return "", fmt.Errorf("%w", errUnknownArch)
		}
	case "Os":
		switch strings.ToLower(r.Rel.Spec.GetOs()) {
		case "linux":
			return referenceData.Ref.Spec.Available.Os.GetLinux(), nil
		case "windows":
			return referenceData.Ref.Spec.Available.Os.GetWindows(), nil
		case "darwin":
			return referenceData.Ref.Spec.Available.Os.GetDarwin(), nil
		default:
			return "", fmt.Errorf("%w", errUnknownOs)
		}
	}

	return "", fmt.Errorf("%w", errUnknownField)
}

// IsInstalled checks if a release is installed.
func (r *Release) IsInstalled() bool {
	logger.StdLog.Debug().Msgf("Release install file: %s", r.VersionFile)

	if _, err := os.Stat(r.VersionFile); err != nil {
		return false
	}

	return true
}

// Install ...
func (r *Release) Install(force bool) {
	var (
		err  error
		link string
	)

	r.Rel.Spec.Arch, err = r.setRealValues("Arch")
	if err != nil {
		logger.StdLog.Fatal().Err(err).Msg("")
	}

	r.Rel.Spec.Os, err = r.setRealValues("Os")
	if err != nil {
		logger.StdLog.Fatal().Err(err).Msg("")
	}

	logger.StdLog.Debug().Msgf("Release Arch: %s", r.Rel.Spec.Arch)
	logger.StdLog.Debug().Msgf("Release Os: %s", r.Rel.Spec.Os)

	r.Rel.Spec.Path, err = homedir.Expand(r.Rel.Spec.Path)
	if err != nil {
		logger.StdLog.Fatal().Err(err).Msg("")
	}

	files := r.templateFiles()

	if referenceData.Ref.Spec.File.GetLink() == "" {
		link = r.Rel.Spec.Path + "/" + files.binary
	} else {
		link = r.Rel.Spec.Path + "/" + referenceData.Ref.Spec.File.GetLink()
	}

	file := link + "_" + r.Rel.Spec.GetVersion()

	if !r.IsInstalled() || force {
		// fetchBinary returns instead of exiting so that its deferred cleanup
		// runs before removeConfig ends the process.
		if err = fetchBinary(&files, file); err != nil {
			r.removeConfig(err)
		}

		out.JumpLine()
		out.Info(
			fmt.Sprintf(
				"File saved as: %s",
				file,
			),
		)
	} else {
		out.Success("This version is already installed")
	}

	_, err = r.GetDefault()
	if err != nil {
		logger.StdLog.Debug().Msgf("No default for release: %s\n", r.Rel.Metadata.GetName())
		r.Rel.Spec.Default = true
		// This should be done only if the current version is declared as default
		// } else {
		// 	if defaultVer != r.Rel.Spec.Version {
		// 		curDefInst := NewInstall(i.Metadata.Release)
		// 		curDefInst.Spec.Version = defaultVer
		// 		curDefInst.Get()
		// 		curDefInst.Spec.Default = false
		// 		curDefInst.SaveConfig()
		// 	}
	}

	r.SaveConfig()

	if r.Rel.Spec.GetDefault() {
		out.JumpLine()
		out.Info(
			fmt.Sprintf(
				"Creating symlink: %s\n",
				link,
			),
		)

		_, err := os.Stat(link)
		if err == nil {
			if err = os.Remove(link); err != nil {
				logger.StdLog.Fatal().Err(err).Msg("Unable to remove symlink")
			}
		} else {
			logger.StdLog.Debug().Msgf("file not found: %s\n", r.Rel.Metadata.GetName())
		}

		if err = os.Symlink(file, link); err != nil {
			logger.StdLog.Fatal().Err(err).Msg("Unable to create symlink")
		}

		r.saveDefault()

		out.Success("Done")
	}
}

// templateFiles renders the reference's file names for this release. A
// template error removes the release config and exits.
func (r *Release) templateFiles() releaseFiles {
	spec := referenceData.Ref.Spec
	render := func(input string) string {
		value, err := utils.TemplateStringRelease(input, &r.Rel)
		if err != nil {
			r.removeConfig(err)
		}

		return value
	}

	return releaseFiles{
		url:          render(spec.File.GetUrl()),
		src:          render(spec.File.GetSrc()),
		checksumURL:  render(spec.Checksum.GetUrl()),
		checksumFile: render(spec.Checksum.GetFile()),
		binaryPath:   render(spec.File.GetBinaryPath()),
		binary:       render(spec.File.GetBinary()),
		mode:         render(spec.File.GetMode()),
	}
}

// fetchBinary downloads the release into a private temporary directory,
// stages the binary according to the release mode and moves it to dst. The
// temporary directory is always removed.
func fetchBinary(files *releaseFiles, dst string) error {
	mode, err := parseReleaseMode(files.mode)
	if err != nil {
		return err
	}

	// Checked before downloading, so a bad reference fails fast.
	if err = files.checkPaths(); err != nil {
		return err
	}

	workDir, err := os.MkdirTemp("", "release-installer-*")
	if err != nil {
		return fmt.Errorf("create download directory: %w", err)
	}

	defer func() {
		if rmErr := os.RemoveAll(workDir); rmErr != nil {
			logger.StdLog.Warn().Err(rmErr).Str("path", workDir).Msg("Unable to remove download directory")
		}
	}()

	downURL := fmt.Sprintf("%s/%s", files.url, files.src)
	getterDownURL := downURL

	out.StepTitle("Release files", 2)

	if referenceData.Ref.Spec.Checksum.GetCheck() {
		getterDownURL = fmt.Sprintf(
			"%s?checksum=file:%s/%s",
			downURL,
			files.checksumURL,
			files.checksumFile,
		)

		out.Info(fmt.Sprintf("Checksum file: %s/%s", files.checksumURL, files.checksumFile))
	}

	out.Info(fmt.Sprintf("Archive file:  %s", downURL))

	out.StepTitle("Downloading files", 2)

	if err = utils.Download(getterDownURL, workDir, true); err != nil {
		return fmt.Errorf("download %s: %w", downURL, err)
	}

	src, err := stageBinary(mode, workDir, files)
	if err != nil {
		return err
	}

	if err = utils.MoveFile(src, dst, dirPerms); err != nil {
		return fmt.Errorf("move binary to %s: %w", dst, err)
	}

	return nil
}
