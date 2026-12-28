use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use ri::config::Config;
use ri::definitions::{Reference, load_reference};
use ri::go_yaml::{self, Style};
use ri::release::Release;

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn default_configuration_matches_viper_bytes_and_mode() {
    let home = tempfile::tempdir().unwrap();
    let selected = home.path().join("nested/state/release-installer.yaml");

    Config::write_default(&selected, home.path()).unwrap();

    let expected = format!(
        "binary:\n    dir: ~/bin\nhomedir: {0}/.release-installer\nreferences:\n    dir: references\n    repo: https://github.com/golgoth31/release-installer-definitions\nreleases:\n    dir: releases\nrepo: https://github.com/golgoth31/release-installer\n",
        home.path().display()
    );
    assert_eq!(std::fs::read_to_string(&selected).unwrap(), expected);
    assert_eq!(
        std::fs::metadata(&selected).unwrap().permissions().mode() & 0o777,
        0o644
    );
}

#[test]
fn existing_default_configuration_is_rewritten_with_go_bytes() {
    let home = tempfile::tempdir().unwrap();
    let state = home.path().join(".release-installer");
    std::fs::create_dir_all(&state).unwrap();
    let selected = state.join("release-installer.yaml");
    std::fs::write(&selected, "repo: https://example.test/custom\n").unwrap();

    Config::load(None, home.path()).unwrap();

    let expected = format!(
        "binary:\n    dir: ~/bin\nhomedir: {0}/.release-installer\nreferences:\n    dir: references\n    repo: https://github.com/golgoth31/release-installer-definitions\nreleases:\n    dir: releases\nrepo: https://example.test/custom\n",
        home.path().display()
    );
    assert_eq!(std::fs::read_to_string(&selected).unwrap(), expected);
}

#[test]
fn installed_manifest_matches_go_bytes() {
    let home = tempfile::tempdir().unwrap();
    let config = Config::defaults(home.path());
    std::fs::create_dir_all(&config.references.dir).unwrap();
    let mut reference: Reference =
        serde_yaml::from_slice(&std::fs::read(fixture("reference.yaml")).unwrap()).unwrap();
    reference.metadata.name = "demo".to_owned();
    std::fs::write(
        config.references.dir.join("demo.yaml"),
        serde_yaml::to_string(&reference).unwrap(),
    )
    .unwrap();
    let mut release = Release::new(&config, "demo", "v1.2.3").unwrap();
    release.installed.api_version = "release/v1".to_owned();
    release.installed.spec.os = "linux".to_owned();
    release.installed.spec.arch = "amd64".to_owned();
    release.installed.spec.path = home.path().join("bin").to_string_lossy().into_owned();
    release.installed.spec.binary = "hugo".to_owned();
    release.installed.spec.default = true;

    let actual = go_yaml::to_string(&release.installed, Style::V2).unwrap();
    let expected = format!(
        "apiVersion: release/v1\nkind: Release\nmetadata:\n  name: demo\nspec:\n  arch: amd64\n  binary: hugo\n  default: true\n  os: linux\n  path: {0}/bin\n  version: v1.2.3\n",
        home.path().display()
    );
    assert_eq!(actual, expected);
}

#[test]
fn reference_definition_matches_go_bytes() {
    let reference: Reference = load_reference(&fixture("reference.yaml")).unwrap();

    let actual = go_yaml::to_string(&reference, Style::V2).unwrap();
    let expected = r#"apiVersion: reference/v1
kind: Reference
metadata:
  name: hugo
  web: https://example.test/hugo
spec:
  available:
    arch:
      amd64: amd64
      arm: armv7
      arm64: arm64
      i386: "386"
    os:
      darwin: darwin
      linux: linux
      windows: windows
  checksum:
    check: true
    file: hugo_{{ .Version }}_SHA256SUMS.txt
    format: sha256
    url: https://example.test/releases/download/{{ .Version }}
  file:
    binary: hugo
    binaryPath: .
    link: ""
    mode: file
    src: hugo_{{ .Version }}_{{ .Os }}_{{ .Arch }}
    url: https://example.test/releases/download/{{ .Version }}
  repo:
    name: hugo
    owner: gohugoio
    type: github
"#;
    assert_eq!(actual, expected);
}

#[test]
fn scalar_emission_matches_go_yaml_v2() {
    let cases = [
        ("-inf", "-inf"),
        ("-.inf", "\"-.inf\""),
        ("0XFF", "\"0XFF\""),
        ("0xff", "\"0xff\""),
        ("0B101", "\"0B101\""),
        ("0B102", "0B102"),
        ("0O77", "\"0O77\""),
        ("0o77", "\"0o77\""),
        ("0XGG", "0XGG"),
        ("0x_DEAD_BEEF", "\"0x_DEAD_BEEF\""),
        ("2023-02-31", "2023-02-31"),
        ("2023-02-28", "\"2023-02-28\""),
        ("2024-02-29", "\"2024-02-29\""),
        ("2023-02-29", "2023-02-29"),
        ("2023-13-01", "2023-13-01"),
        ("2023-1-2", "\"2023-1-2\""),
        ("2023-01-01T0:0:0Z", "\"2023-01-01T0:0:0Z\""),
        ("2023-01-01T24:00:00Z", "2023-01-01T24:00:00Z"),
        ("2023-01-01 00:00:00", "\"2023-01-01 00:00:00\""),
        ("2023-01-01 00:00:00Z", "2023-01-01 00:00:00Z"),
        (
            "2023-01-01T00:00:00.123456789123Z",
            "\"2023-01-01T00:00:00.123456789123Z\"",
        ),
        ("2023-01-01T00:00:00.Z", "2023-01-01T00:00:00.Z"),
        ("2023-01-01T00:00:00z", "2023-01-01T00:00:00z"),
        ("2023-01-01T00:00:00+24:00", "\"2023-01-01T00:00:00+24:00\""),
        ("2023-01-01T00:00:00+25:00", "2023-01-01T00:00:00+25:00"),
        ("2023-01-01T00:00:00+01:60", "\"2023-01-01T00:00:00+01:60\""),
        ("2023-01-01T00:00:00+01:61", "2023-01-01T00:00:00+01:61"),
    ];

    for (value, expected) in cases {
        let actual = go_yaml::to_string(&serde_json::json!({ "name": value }), Style::V2)
            .unwrap_or_else(|error| panic!("failed to emit {value:?}: {error}"));
        assert_eq!(actual, format!("name: {expected}\n"), "value: {value:?}");
    }
}

#[test]
fn signed_integer_emission_matches_go_yaml_v2() {
    let cases = [
        ("+0x7fffffffffffffff", "\"+0x7fffffffffffffff\""),
        ("+0x8000000000000000", "+0x8000000000000000"),
        ("+0x8000000000000001", "+0x8000000000000001"),
        ("0x8000000000000000", "\"0x8000000000000000\""),
        ("0xffffffffffffffff", "\"0xffffffffffffffff\""),
        ("0x10000000000000000", "0x10000000000000000"),
        ("-0x8000000000000000", "\"-0x8000000000000000\""),
        ("-0x8000000000000001", "-0x8000000000000001"),
        ("+0o777777777777777777777", "\"+0o777777777777777777777\""),
        ("+0o1000000000000000000000", "+0o1000000000000000000000"),
        ("-0o1000000000000000000000", "\"-0o1000000000000000000000\""),
        ("-0o1000000000000000000001", "-0o1000000000000000000001"),
        ("+0x_8000000000000000", "+0x_8000000000000000"),
        ("-+1", "-+1"),
        ("+-1", "+-1"),
        ("--1", "--1"),
        ("++1", "++1"),
        ("-+0x1", "-+0x1"),
        ("+-0x1", "+-0x1"),
        ("-+0b1", "-+0b1"),
        ("++0x1", "++0x1"),
    ];

    for (value, expected) in cases {
        let actual = go_yaml::to_string(&serde_json::json!({ "name": value }), Style::V2)
            .unwrap_or_else(|error| panic!("failed to emit {value:?}: {error}"));
        assert_eq!(actual, format!("name: {expected}\n"), "value: {value:?}");
    }
}

#[test]
fn json_migration_uses_the_same_definition_bytes_and_mode() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("reference.yaml");

    ri::definitions::migrate_json_to_yaml(&fixture("definition.json"), &output).unwrap();

    let migrated: Reference = load_reference(&output).unwrap();
    let expected = go_yaml::to_string(&migrated, Style::V2).unwrap();
    assert_eq!(std::fs::read_to_string(&output).unwrap(), expected);
    assert_eq!(
        std::fs::metadata(&output).unwrap().permissions().mode() & 0o777,
        0o644
    );
}
