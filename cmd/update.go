package cmd

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"syscall"

	"github.com/mitchellh/go-homedir"
	"github.com/spf13/cobra"

	"github.com/golgoth31/release-installer/configs"
	logger "github.com/golgoth31/release-installer/pkg/log"
	"github.com/golgoth31/release-installer/pkg/reference"
	"github.com/golgoth31/release-installer/pkg/release"
	"github.com/golgoth31/release-installer/pkg/utils"
)

var updateCmd = &cobra.Command{
	Use:   "update",
	Short: "Update my binary and the releases definitions",
	Run: func(_ *cobra.Command, _ []string) {
		ref := reference.New(conf, "myself")
		list := ref.ListVersions(1)

		out.JumpLine()
		out.Info(fmt.Sprintf("Current ri version: %s", configs.Version))

		if configs.Version != list[0] || cmdForce {
			out.StepTitle(fmt.Sprintf("Updating ri binary from %s to %s", configs.Version, list[0]), level1)

			inst := release.New(conf, "myself", list[0])
			inst.Rel.Spec.Arch = runtime.GOARCH
			inst.Rel.Spec.Os = runtime.GOOS
			inst.Rel.Spec.Default = true
			inst.Rel.Spec.Path = cmdPath

			inst.Install(cmdForce)

			path, err := homedir.Expand(inst.Rel.Spec.Path)
			if err != nil {
				logger.StdLog.Fatal().Err(err).Msg("")
			}

			reexecUpdatedBinary(path, list[0])
		} else {
			out.StepTitle("No need to update ri binary", level1)
		}

		out.StepTitle("Updating reference definitions", level1)

		if err := os.RemoveAll(conf.Reference.Path); err != nil {
			logger.StdLog.Fatal().Err(err).Msg("Unable to remove old references")
		}

		if err := utils.Download(
			fmt.Sprintf(
				"%s/%s",
				conf.Reference.Repo,
				"releases/download/latest/ri-releases-definitions.tar.gz",
			),
			conf.Reference.Path,
			true,
		); err != nil {
			logger.StdLog.Fatal().Err(err).Msg("")
		}

		out.JumpLine()
		out.Success("Done")
	},
}

func registerUpdateCmd() {
	rootCmd.AddCommand(updateCmd)

	updateCmd.PersistentFlags().StringVarP(
		&cmdPath,
		"path",
		"p",
		"~/bin",
		"Destination to install binary in, should be set in your \"$PATH\"",
	)

	updateCmd.PersistentFlags().BoolVarP(&cmdForce, "force", "f", false, "Force update")
}

func reexecUpdatedBinary(installPath, version string) {
	if version == "" || strings.Contains(version, "..") || strings.ContainsAny(version, `/\`) {
		logger.StdLog.Fatal().Msg("invalid update version")
	}

	binPath := filepath.Join(installPath, "ri_"+version)
	// Re-exec the ri binary that this process just installed.
	if err := syscall.Exec(binPath, os.Args, os.Environ()); err != nil { //nolint:gosec // G204: path is the binary written by this updater
		logger.StdLog.Fatal().Err(err).Msg(binPath)
	}
}
