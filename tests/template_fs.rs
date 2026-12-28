use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use ri::config::Config;
use ri::definitions::{InstalledReleaseSpec, Reference};
use ri::release::Release;

#[test]
fn hugo_template_matches_the_go_behavior() {
    let spec = InstalledReleaseSpec {
        version: "v0.172.4".to_owned(),
        os: "darwin".to_owned(),
        arch: "arm64".to_owned(),
        path: "~/bin".to_owned(),
        binary: "hugo".to_owned(),
        default: false,
    };
    let input = "{{ if eq .Os \"windows\" }}hugo_{{ trimPrefix \"v\" .Version }}_windows-{{ .Arch }}.zip{{ else if eq .Os \"darwin\" }}hugo_{{ trimPrefix \"v\" .Version }}_darwin-universal.pkg{{ else }}hugo_{{ trimPrefix \"v\" .Version }}_{{ .Os }}-{{ .Arch }}.tar.gz{{ end }}";

    assert_eq!(
        ri::template::render(input, &spec).unwrap(),
        "hugo_0.172.4_darwin-universal.pkg"
    );
}

#[test]
fn parent_traversal_is_rejected() {
    let base = tempfile::tempdir().unwrap();
    assert!(ri::fsutil::ensure_within(base.path(), Path::new("../outside")).is_err());
    assert!(ri::fsutil::ensure_within(base.path(), Path::new("/tmp/outside")).is_err());
}

#[test]
fn invalid_template_returns_an_error() {
    let spec = test_spec();

    assert!(matches!(
        ri::template::render("{{ if }}", &spec),
        Err(ri::Error::InvalidInput(_))
    ));
}

#[test]
fn template_render_failures_return_invalid_input() {
    assert!(matches!(
        ri::template::render("{{ trimPrefix \"v\" }}", &test_spec()),
        Err(ri::Error::InvalidInput(_))
    ));
}

#[test]
fn template_output_is_bounded() {
    let input = "{{ range 2000 }}{{ repeat 1024 \"x\" }}{{ end }}";

    assert!(matches!(
        ri::template::render(input, &test_spec()),
        Err(ri::Error::InvalidInput(_))
    ));
}

#[test]
fn template_iterations_are_bounded() {
    assert!(matches!(
        ri::template::render("{{ range 10001 }}x{{ end }}", &test_spec()),
        Err(ri::Error::InvalidInput(_))
    ));
}

#[test]
fn ensure_within_accepts_normal_paths_without_creating_them() {
    let base = tempfile::tempdir().unwrap();

    let full = ri::fsutil::ensure_within(base.path(), Path::new("nested/./file")).unwrap();

    assert_eq!(full, base.path().join("nested/./file"));
    assert!(!base.path().join("nested").exists());
}

#[test]
fn copy_atomic_copies_sets_mode_and_preserves_the_source() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("base");
    let parent = base.join("nested");
    std::fs::create_dir_all(&parent).unwrap();
    let source = temp.path().join("source");
    let destination = parent.join("destination");
    std::fs::write(&source, b"new contents").unwrap();
    std::fs::write(&destination, b"old contents").unwrap();

    ri::fsutil::copy_atomic(&base, &source, Path::new("nested/destination"), 0o640).unwrap();

    assert_eq!(std::fs::read(&source).unwrap(), b"new contents");
    assert_eq!(std::fs::read(&destination).unwrap(), b"new contents");
    assert_eq!(
        std::fs::metadata(&destination)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
}

#[test]
fn copy_atomic_rejects_a_parent_that_canonicalizes_outside_the_base() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("base");
    let outside = temp.path().join("outside");
    std::fs::create_dir(&base).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, base.join("link")).unwrap();
    let source = temp.path().join("source");
    std::fs::write(&source, b"contents").unwrap();

    assert!(matches!(
        ri::fsutil::copy_atomic(&base, &source, Path::new("link/escape"), 0o600),
        Err(ri::Error::InvalidInput(_))
    ));
    assert!(!outside.join("escape").exists());
}

#[test]
fn copy_atomic_requires_the_caller_to_create_the_parent() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("base");
    std::fs::create_dir(&base).unwrap();
    let source = temp.path().join("source");
    std::fs::write(&source, b"contents").unwrap();

    assert!(ri::fsutil::copy_atomic(&base, &source, Path::new("missing/file"), 0o600).is_err());
    assert!(!base.join("missing").exists());
}

#[test]
fn release_new_loads_its_reference_and_computes_paths() {
    let temp = tempfile::tempdir().unwrap();
    let config = config_with_reference(temp.path(), "hugo", "hugo-binary");

    let release = Release::new(&config, "hugo", "v0.172.4").unwrap();

    assert_eq!(release.reference.metadata.name, "hugo");
    assert_eq!(release.installed.api_version, "release/v1");
    assert_eq!(release.installed.kind, "Release");
    assert_eq!(release.installed.metadata.name, "hugo");
    assert_eq!(release.installed.spec.version, "v0.172.4");
    assert_eq!(release.installed.spec.binary, "hugo-binary");
    assert_eq!(release.paths.install_dir, config.releases.dir.join("hugo"));
    assert_eq!(
        release.paths.version_file,
        config.releases.dir.join("hugo/v0.172.4.yaml")
    );
    assert_eq!(
        release.paths.default_file,
        config.releases.dir.join("hugo/default")
    );
}

#[test]
fn release_instances_keep_their_own_reference() {
    let temp = tempfile::tempdir().unwrap();
    let config = config_with_reference(temp.path(), "hugo", "first-binary");
    let first = Release::new(&config, "hugo", "v1.0.0").unwrap();
    write_reference(&config, "hugo", "second-binary");

    let second = Release::new(&config, "hugo", "v2.0.0").unwrap();

    assert_eq!(first.reference.spec.file.binary, "first-binary");
    assert_eq!(second.reference.spec.file.binary, "second-binary");
}

#[test]
fn release_new_supports_the_builtin_myself_reference() {
    let temp = tempfile::tempdir().unwrap();
    let config = Config::defaults(temp.path());

    let release = Release::new(&config, "myself", "v1.0.0").unwrap();

    assert_eq!(release.reference.metadata.name, "release-installer");
    assert_eq!(release.installed.spec.binary, "ri");
}

#[test]
fn release_load_reads_the_instances_manifest() {
    let temp = tempfile::tempdir().unwrap();
    let config = config_with_reference(temp.path(), "hugo", "hugo-binary");
    let new_release = Release::new(&config, "hugo", "v0.172.4").unwrap();
    std::fs::create_dir_all(&new_release.paths.install_dir).unwrap();
    let mut installed = new_release.installed.clone();
    installed.metadata.web = "https://example.test/hugo".to_owned();
    installed.spec.os = "darwin".to_owned();
    installed.spec.arch = "arm64".to_owned();
    installed.spec.path = "~/bin".to_owned();
    installed.spec.default = true;
    std::fs::write(
        &new_release.paths.version_file,
        serde_yaml::to_string(&installed).unwrap(),
    )
    .unwrap();

    let loaded = Release::load(&config, "hugo", "v0.172.4").unwrap();

    assert_eq!(loaded.installed.metadata.web, "https://example.test/hugo");
    assert_eq!(loaded.installed.spec.os, "darwin");
    assert_eq!(loaded.installed.spec.arch, "arm64");
    assert_eq!(loaded.installed.spec.path, "~/bin");
    assert!(loaded.installed.spec.default);
    assert_eq!(loaded.reference.spec.file.binary, "hugo-binary");
    assert_eq!(loaded.paths.version_file, new_release.paths.version_file);
}

#[test]
fn release_default_version_distinguishes_missing_from_other_io_errors() {
    let temp = tempfile::tempdir().unwrap();
    let config = config_with_reference(temp.path(), "hugo", "hugo-binary");
    let release = Release::new(&config, "hugo", "v1.0.0").unwrap();

    assert_eq!(release.default_version().unwrap(), None);

    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    std::fs::write(&release.paths.default_file, "v1.0.0").unwrap();
    assert_eq!(
        release.default_version().unwrap(),
        Some("v1.0.0".to_owned())
    );

    std::fs::remove_file(&release.paths.default_file).unwrap();
    std::fs::create_dir(&release.paths.default_file).unwrap();
    assert!(matches!(release.default_version(), Err(ri::Error::Io(_))));
}

#[test]
fn release_list_versions_returns_sorted_unique_yaml_versions() {
    let temp = tempfile::tempdir().unwrap();
    let config = config_with_reference(temp.path(), "hugo", "hugo-binary");
    let release = Release::new(&config, "hugo", "v1.0.0").unwrap();

    assert_eq!(release.list_versions().unwrap(), Vec::<String>::new());

    let nested = release.paths.install_dir.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    for path in [
        release.paths.install_dir.join("v2.0.0.yaml"),
        release.paths.install_dir.join("v1.0.0.yaml"),
        nested.join("v1.0.0.yaml"),
        release.paths.install_dir.join("default"),
        release.paths.install_dir.join("notes.txt"),
        release.paths.install_dir.join("v3.0.0.yaml.bak"),
    ] {
        std::fs::write(path, b"").unwrap();
    }

    assert_eq!(
        release.list_versions().unwrap(),
        vec!["v1.0.0".to_owned(), "v2.0.0".to_owned()]
    );
}

#[test]
fn release_new_rejects_unsafe_name_and_version_paths() {
    let temp = tempfile::tempdir().unwrap();
    let config = config_with_reference(temp.path(), "hugo", "hugo-binary");

    assert!(Release::new(&config, "../outside", "v1.0.0").is_err());
    assert!(Release::new(&config, "hugo", "../outside").is_err());
}

fn config_with_reference(home: &Path, name: &str, binary: &str) -> Config {
    let mut config = Config::defaults(home);
    config.references.dir = home.join("references");
    config.releases.dir = home.join("releases");
    write_reference(&config, name, binary);
    config
}

fn write_reference(config: &Config, name: &str, binary: &str) {
    let mut reference: Reference =
        serde_yaml::from_slice(include_bytes!("fixtures/reference.yaml")).unwrap();
    reference.metadata.name = name.to_owned();
    reference.spec.file.binary = binary.to_owned();
    std::fs::create_dir_all(&config.references.dir).unwrap();
    std::fs::write(
        config.references.dir.join(format!("{name}.yaml")),
        serde_yaml::to_string(&reference).unwrap(),
    )
    .unwrap();
}

fn test_spec() -> InstalledReleaseSpec {
    InstalledReleaseSpec {
        version: "v1.0.0".to_owned(),
        os: "linux".to_owned(),
        arch: "amd64".to_owned(),
        path: "~/bin".to_owned(),
        binary: "example".to_owned(),
        default: false,
    }
}
