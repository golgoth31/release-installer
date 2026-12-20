// Copyright © 2020 David Sabatie <david.sabatie@notrenet.com>
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU General Public License for more details.
//
// You should have received a copy of the GNU General Public License
// along with this program. If not, see <http://www.gnu.org/licenses/>.

package cmd

import (
	"fmt"

	"github.com/spf13/cobra"

	"github.com/golgoth31/release-installer/configs"
)

// versionCmd represents the couchdb command.
var versionCmd = &cobra.Command{
	Use:   "version",
	Short: "Show the ri version",
	Run: func(_ *cobra.Command, _ []string) {
		out.NoFormat(
			fmt.Sprintf(
				"Version: %v\nBuild date: %v\nBuild by: %s\n",
				configs.Version,
				configs.Date,
				configs.BuiltBy,
			),
		)
	},
}

func registerVersionCmd() {
	rootCmd.AddCommand(versionCmd)
}
