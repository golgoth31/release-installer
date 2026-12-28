use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use ri::Error;
use ri::config::Config;
use ri::definitions::{
    InstalledRelease, Reference, load_installed, load_reference, migrate_json_to_yaml,
    myself_reference, validate_definition_activation,
};

#[test]
fn load_reference_reads_all_yaml_fields() {
    let reference = load_reference(&fixture("reference.yaml")).unwrap();

    assert_eq!(reference.api_version, "reference/v1");
    assert_eq!(reference.kind, "Reference");
    assert_eq!(reference.metadata.name, "hugo");
    assert_eq!(reference.metadata.web, "https://example.test/hugo");
    assert_eq!(reference.spec.repo.kind, "github");
    assert_eq!(reference.spec.repo.name, "hugo");
    assert_eq!(reference.spec.repo.owner, "gohugoio");
    assert_eq!(reference.spec.file.binary, "hugo");
    assert_eq!(reference.spec.file.binary_path, ".");
    assert_eq!(reference.spec.file.mode, "file");
    assert!(reference.spec.checksum.check);
    assert_eq!(reference.spec.checksum.format, "sha256");
    assert_eq!(reference.spec.available.os.linux, "linux");
    assert_eq!(reference.spec.available.os.windows, "windows");
    assert_eq!(reference.spec.available.os.darwin, "darwin");
    assert_eq!(reference.spec.available.arch.i386, "386");
    assert_eq!(reference.spec.available.arch.amd64, "amd64");
    assert_eq!(reference.spec.available.arch.arm64, "arm64");
    assert_eq!(reference.spec.available.arch.arm, "armv7");
}

#[test]
fn load_installed_reads_all_yaml_fields() {
    let installed = load_installed(&fixture("release.yaml")).unwrap();

    assert_eq!(installed.api_version, "release/v1");
    assert_eq!(installed.kind, "Release");
    assert_eq!(installed.metadata.name, "hugo");
    assert_eq!(installed.metadata.web, "https://example.test/hugo");
    assert_eq!(installed.spec.version, "v0.172.4");
    assert_eq!(installed.spec.os, "darwin");
    assert_eq!(installed.spec.arch, "arm64");
    assert_eq!(installed.spec.path, "~/bin");
    assert_eq!(installed.spec.binary, "hugo");
    assert!(!installed.spec.default);
}

#[test]
fn empty_metadata_web_is_omitted_and_defaults_when_loaded() {
    let mut installed = load_installed(&fixture("release.yaml")).unwrap();
    installed.metadata.web.clear();

    let yaml = serde_yaml::to_string(&installed).unwrap();
    assert!(!yaml.contains("web:"), "{yaml}");
    let loaded: InstalledRelease = serde_yaml::from_str(&yaml).unwrap();
    assert_eq!(loaded.metadata.web, "");
}

#[test]
fn missing_required_reference_fields_are_not_defaulted() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("missing.yaml");
    std::fs::write(
        &path,
        "apiVersion: reference/v1\nkind: Reference\nmetadata:\n  name: hugo\n  web: ''\n",
    )
    .unwrap();

    assert!(matches!(load_reference(&path), Err(Error::Yaml(_))));
}

#[test]
fn missing_required_installed_fields_are_not_defaulted() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("missing.yaml");
    std::fs::write(
        &path,
        "apiVersion: release/v1\nkind: Release\nmetadata:\n  name: hugo\n  web: ''\nspec:\n  version: v1.0.0\n",
    )
    .unwrap();

    assert!(matches!(load_installed(&path), Err(Error::Yaml(_))));
}

#[test]
fn reference_validation_rejects_an_empty_name() {
    let mut reference = reference_fixture();
    reference.metadata.name = " \t".to_owned();

    assert_invalid(reference.validate());
}

#[test]
fn reference_validation_rejects_empty_repository_coordinates() {
    for coordinate in 0..3 {
        let mut reference = reference_fixture();
        match coordinate {
            0 => reference.spec.repo.kind.clear(),
            1 => reference.spec.repo.name.clear(),
            _ => reference.spec.repo.owner.clear(),
        }

        assert_invalid(reference.validate());
    }
}

#[test]
fn reference_validation_rejects_an_empty_binary_name() {
    let mut reference = reference_fixture();
    reference.spec.file.binary.clear();

    assert_invalid(reference.validate());
}

#[test]
fn reference_validation_rejects_an_unknown_api_version() {
    let mut reference = reference_fixture();
    reference.api_version = "install/v1".to_owned();

    assert_invalid(reference.validate());
}

#[test]
fn reference_validation_rejects_a_version_that_does_not_match_the_kind() {
    let mut reference = reference_fixture();
    reference.kind = "Release".to_owned();

    assert_invalid(reference.validate());
}

#[test]
fn installed_validation_rejects_empty_names() {
    for field in 0..2 {
        let mut installed = installed_fixture();
        match field {
            0 => installed.metadata.name.clear(),
            _ => installed.spec.binary.clear(),
        }

        assert_invalid(installed.validate());
    }
}

#[test]
fn installed_validation_rejects_a_non_release_api_version() {
    let mut installed = installed_fixture();
    installed.api_version = "reference/v1".to_owned();

    assert_invalid(installed.validate());
}

#[test]
fn myself_reference_preserves_the_self_update_contract() {
    let home = tempfile::tempdir().unwrap();
    let mut config = Config::defaults(home.path());
    config.repo = "https://example.test/repo".to_owned();

    let reference = myself_reference(&config);

    assert_eq!(reference.api_version, "release/v1");
    assert_eq!(reference.kind, "Release");
    assert_eq!(reference.metadata.name, "release-installer");
    assert_eq!(reference.metadata.web, config.repo);
    assert_eq!(reference.spec.repo.kind, "github");
    assert_eq!(reference.spec.repo.name, "release-installer");
    assert_eq!(reference.spec.repo.owner, "golgoth31");
    assert_eq!(
        reference.spec.file.url,
        "https://example.test/repo/releases/download/{{ .Version }}"
    );
    assert_eq!(
        reference.spec.file.src,
        "ri_{{ .Version }}_{{ .Os }}_{{ .Arch }}"
    );
    assert_eq!(reference.spec.file.binary, "ri");
    assert_eq!(reference.spec.file.mode, "file");
    assert_eq!(reference.spec.file.binary_path, ".");
    assert_eq!(reference.spec.file.link, "");
    assert!(reference.spec.checksum.check);
    assert_eq!(
        reference.spec.checksum.url,
        "https://example.test/repo/releases/download/{{ .Version }}"
    );
    assert_eq!(
        reference.spec.checksum.file,
        "ri_{{ .Version }}_SHA256SUMS.txt"
    );
    assert_eq!(reference.spec.checksum.format, "sha256");
    assert_eq!(reference.spec.available.os.linux, "linux");
    assert_eq!(reference.spec.available.os.windows, "windows");
    assert_eq!(reference.spec.available.os.darwin, "darwin");
    assert_eq!(reference.spec.available.arch.i386, "386");
    assert_eq!(reference.spec.available.arch.amd64, "amd64");
    assert_eq!(reference.spec.available.arch.arm64, "arm64");
    assert_eq!(reference.spec.available.arch.arm, "armv7");
    reference.validate().unwrap();
}

#[test]
fn definition_activation_requires_a_safe_matching_filename_stem() {
    let mut reference = reference_fixture();
    let mut names = std::collections::HashSet::new();

    let mismatch =
        validate_definition_activation(Path::new("foo.yaml"), &reference, &mut names).unwrap_err();
    assert!(mismatch.to_string().contains("foo.yaml"), "{mismatch}");

    reference.metadata.name = "../hugo".to_owned();
    assert!(
        validate_definition_activation(Path::new("hugo.yaml"), &reference, &mut names).is_err()
    );
    reference.metadata.name = "..\\hugo".to_owned();
    assert!(
        validate_definition_activation(Path::new("hugo.yaml"), &reference, &mut names).is_err()
    );
}

#[test]
fn definition_activation_rejects_duplicate_logical_names() {
    let reference = reference_fixture();
    let mut names = std::collections::HashSet::new();
    validate_definition_activation(Path::new("hugo.yaml"), &reference, &mut names).unwrap();

    let error =
        validate_definition_activation(Path::new("nested/hugo.yaml"), &reference, &mut names)
            .unwrap_err();

    assert!(error.to_string().contains("duplicate"), "{error}");
}

#[test]
fn migration_preserves_fields_and_loads_as_a_reference() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("nested/definition.yaml");

    migrate_json_to_yaml(&fixture("definition.json"), &output).unwrap();

    let bytes = std::fs::read(&output).unwrap();
    let yaml: serde_yaml::Value = serde_yaml::from_slice(&bytes).unwrap();
    assert_eq!(yaml["apiVersion"].as_str(), Some("reference/v1"));
    assert_eq!(yaml["spec"]["file"]["binaryPath"].as_str(), Some("."));
    assert_eq!(
        yaml["spec"]["available"]["arch"]["arm64"].as_str(),
        Some("arm64")
    );
    assert_eq!(
        std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let reference = load_reference(&output).unwrap();
    assert_eq!(reference.metadata.name, "hugo");
    assert_eq!(reference.spec.file.binary_path, ".");
    assert_eq!(reference.spec.available.arch.arm64, "arm64");
}

#[test]
fn migration_rejects_invalid_json_without_creating_output() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("invalid.json");
    let output = temp.path().join("definition.yaml");
    std::fs::write(&input, b"{not json").unwrap();

    assert!(matches!(
        migrate_json_to_yaml(&input, &output),
        Err(Error::Json(_))
    ));
    assert!(!output.exists());
}

#[test]
fn migration_cli_requires_exactly_two_arguments() {
    for arguments in [
        vec![],
        vec!["input.json"],
        vec!["in.json", "out.yaml", "extra"],
    ] {
        let mut command = Command::cargo_bin("migrate-definitions").unwrap();
        command.args(arguments).assert().failure();
    }
}

#[test]
fn migration_cli_converts_a_definition() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("definition.yaml");
    let mut command = Command::cargo_bin("migrate-definitions").unwrap();

    command
        .arg(fixture("definition.json"))
        .arg(&output)
        .assert()
        .success();

    assert_eq!(load_reference(&output).unwrap().metadata.name, "hugo");
}

#[test]
fn migration_cli_returns_a_nonzero_exit_code_on_error() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("invalid.json");
    let output = temp.path().join("definition.yaml");
    std::fs::write(&input, b"{not json").unwrap();
    let mut command = Command::cargo_bin("migrate-definitions").unwrap();

    command.arg(input).arg(&output).assert().failure();

    assert!(!output.exists());
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn reference_fixture() -> Reference {
    serde_yaml::from_slice(&std::fs::read(fixture("reference.yaml")).unwrap()).unwrap()
}

fn installed_fixture() -> InstalledRelease {
    serde_yaml::from_slice(&std::fs::read(fixture("release.yaml")).unwrap()).unwrap()
}

fn assert_invalid<T>(result: ri::Result<T>) {
    assert!(matches!(result, Err(Error::InvalidInput(_))));
}
