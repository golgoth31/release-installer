// Package release ...
package release

import (
	"errors"
	"fmt"
	"os"
	"strings"

	"github.com/mitchellh/go-homedir"

	logger "github.com/golgoth31/release-installer/pkg/log"
	"github.com/golgoth31/release-installer/pkg/output"
	"github.com/golgoth31/release-installer/pkg/reference"
	"github.com/golgoth31/release-installer/pkg/utils"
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

// Install downloads and installs the release binary.
func (r *Release) Install(force bool) {
	r.prepareInstallSpec()

	values := r.renderInstallValues()
	link := installLink(r.Rel.Spec.Path, values.binaryFile)
	file := link + "_" + r.Rel.Spec.GetVersion()

	if !r.IsInstalled() || force {
		r.fetchAndPlace(&values, file)
	} else {
		out.Success("This version is already installed")
	}

	r.markDefaultIfMissing()
	r.SaveConfig()

	if r.Rel.Spec.GetDefault() {
		r.activateDefault(file, link)
	}
}

type installValues struct {
	releaseURL       string
	releaseFileName  string
	checksumURL      string
	checksumFileName string
	binaryPath       string
	binaryFile       string
	releaseMode      string
}

func (r *Release) prepareInstallSpec() {
	var err error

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
}

func (r *Release) renderInstallValues() installValues {
	return installValues{
		releaseURL:       r.templateOrRevert(referenceData.Ref.Spec.File.GetUrl()),
		releaseFileName:  r.templateOrRevert(referenceData.Ref.Spec.File.GetSrc()),
		checksumURL:      r.templateOrRevert(referenceData.Ref.Spec.Checksum.GetUrl()),
		checksumFileName: r.templateOrRevert(referenceData.Ref.Spec.Checksum.GetFile()),
		binaryPath:       r.templateOrRevert(referenceData.Ref.Spec.File.GetBinaryPath()),
		binaryFile:       r.templateOrRevert(referenceData.Ref.Spec.File.GetBinary()),
		releaseMode:      r.templateOrRevert(referenceData.Ref.Spec.File.GetMode()),
	}
}

func (r *Release) templateOrRevert(raw string) string {
	value, err := utils.TemplateStringRelease(raw, &r.Rel)
	if err != nil {
		r.removeConfig(err)
	}

	return value
}

func installLink(installPath, binaryFile string) string {
	if referenceData.Ref.Spec.File.GetLink() == "" {
		return installPath + "/" + binaryFile
	}

	return installPath + "/" + referenceData.Ref.Spec.File.GetLink()
}

func (r *Release) fetchAndPlace(values *installValues, dest string) {
	srcFile := r.sourceFileName(values)
	r.downloadRelease(values)

	if values.releaseMode == "pkg" {
		r.extractPkgBinary(values)
	}

	if err := utils.MoveFile(
		fmt.Sprintf("/tmp/%s/%s", values.binaryPath, srcFile),
		dest,
		dirPerms,
	); err != nil {
		r.removeConfig(err)
	}

	out.JumpLine()
	out.Info(fmt.Sprintf("File saved as: %s", dest))
}

func (r *Release) sourceFileName(values *installValues) string {
	switch values.releaseMode {
	case "file":
		return values.releaseFileName
	case "archive", "pkg":
		return values.binaryFile
	default:
		r.removeConfig(fmt.Errorf("%w", errUnknownMode))

		return ""
	}
}

func (r *Release) downloadRelease(values *installValues) {
	downURL := fmt.Sprintf("%s/%s", values.releaseURL, values.releaseFileName)
	getterDownURL := downURL

	out.StepTitle("Release files", 2)

	if referenceData.Ref.Spec.Checksum.GetCheck() {
		getterDownURL = fmt.Sprintf(
			"%s?checksum=file:%s/%s",
			downURL,
			values.checksumURL,
			values.checksumFileName,
		)

		out.Info(fmt.Sprintf("Checksum file: %s/%s", values.checksumURL, values.checksumFileName))
	}

	out.Info(fmt.Sprintf("Archive file:  %s", downURL))
	out.StepTitle("Downloading files", 2)

	if errDownload := utils.Download(getterDownURL, "/tmp", true); errDownload != nil {
		r.removeConfig(errDownload)
	}
}

func (r *Release) extractPkgBinary(values *installValues) {
	pkgPath := fmt.Sprintf("/tmp/%s", values.releaseFileName)
	extractedPath := fmt.Sprintf("/tmp/%s/%s", values.binaryPath, values.binaryFile)

	if errExtract := utils.ExtractPkgFile(pkgPath, values.binaryFile, extractedPath); errExtract != nil {
		r.removeConfig(errExtract)
	}

	_ = os.Remove(pkgPath)
}

func (r *Release) markDefaultIfMissing() {
	if _, err := r.GetDefault(); err != nil {
		logger.StdLog.Debug().Msgf("No default for release: %s\n", r.Rel.Metadata.GetName())
		r.Rel.Spec.Default = true
	}
}

func (r *Release) activateDefault(file, link string) {
	out.JumpLine()
	out.Info(fmt.Sprintf("Creating symlink: %s\n", link))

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
