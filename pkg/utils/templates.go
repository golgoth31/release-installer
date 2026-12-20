package utils

import (
	"bytes"
	"fmt"
	"html/template"

	"github.com/Masterminds/sprig/v3"
	release_proto "github.com/golgoth31/release-installer/pkg/proto/release"
)

// templateFuncs is built once: sprig.FuncMap allocates ~200 entries per call,
// and template.Funcs copies the map, so sharing it is safe.
var templateFuncs = sprig.FuncMap()

// TemplateStringRelease renders input as a Go template over the release spec.
// A template that does not parse or fails to execute returns an error.
func TemplateStringRelease(input string, spec *release_proto.Release) (string, error) {
	templateString, err := template.
		New("templateString").
		Funcs(templateFuncs).
		Parse(input)
	if err != nil {
		return "", fmt.Errorf("parse template %q: %w", input, err)
	}

	var templateBuffer bytes.Buffer
	if err = templateString.Execute(&templateBuffer, spec.Spec); err != nil {
		return "", fmt.Errorf("render template %q: %w", input, err)
	}

	return templateBuffer.String(), nil
}
