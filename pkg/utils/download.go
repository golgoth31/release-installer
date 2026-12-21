package utils

import (
	"context"
	"os"

	"github.com/hashicorp/go-getter/v2"

	"github.com/golgoth31/release-installer/pkg/progressbar"
)

var defaultProgressBar getter.ProgressTracker = progressbar.New()

func Download(src, dst string, progress bool) error {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()

	// Build the client
	pwd, err := os.Getwd()
	if err != nil {
		return err
	}

	req := &getter.Request{
		Src:     src,
		Dst:     dst,
		Pwd:     pwd,
		GetMode: getter.ModeAny,
	}
	if progress {
		req.ProgressListener = defaultProgressBar
	}

	client := &getter.Client{}

	_, err = client.Get(ctx, req)

	return err
}
