use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use ri::Error;
use ri::config::Config;

#[test]
fn custom_config_does_not_move_the_state_directory() {
    let home = tempfile::tempdir().unwrap();
    let custom = home.path().join("custom.yaml");
    std::fs::write(&custom, "repo: https://example.test/repo\n").unwrap();

    let config = Config::load(Some(&custom), home.path()).unwrap();

    assert_eq!(
        Config::state_dir(home.path()),
        home.path().join(".release-installer")
    );
    assert_eq!(config.homedir, home.path().join(".release-installer"));
}

#[test]
fn missing_explicit_file_returns_invalid_input() {
    let home = tempfile::tempdir().unwrap();
    let missing = home.path().join("missing.yaml");

    let error = Config::load(Some(&missing), home.path()).unwrap_err();

    assert!(matches!(error, Error::InvalidInput(_)));
    assert!(!Config::state_dir(home.path()).exists());
}

#[test]
fn missing_default_file_returns_defaults_without_writing() {
    let home = tempfile::tempdir().unwrap();

    let config = Config::load(None, home.path()).unwrap();
    let state = home.path().join(".release-installer");

    assert_eq!(config.homedir, state);
    assert_eq!(
        config.references.dir,
        home.path().join(".release-installer/references")
    );
    assert_eq!(
        config.references.repo,
        "https://github.com/golgoth31/release-installer-definitions"
    );
    assert_eq!(
        config.releases.dir,
        home.path().join(".release-installer/releases")
    );
    assert_eq!(config.binary.dir, PathBuf::from("~/bin"));
    assert_eq!(
        config.repo,
        "https://github.com/golgoth31/release-installer"
    );
    assert!(!home.path().join(".release-installer").exists());
}

#[test]
fn config_file_overlays_defaults_and_resolves_relative_directories() {
    let home = tempfile::tempdir().unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/config.yaml");

    let config = Config::load(Some(&fixture), home.path()).unwrap();
    let state = home.path().join(".release-installer");

    assert_eq!(config.homedir, state);
    assert_eq!(config.references.dir, state.join("custom-references"));
    assert_eq!(config.references.repo, "https://example.test/definitions");
    assert_eq!(config.releases.dir, state.join("custom-releases"));
    assert_eq!(config.binary.dir, PathBuf::from("~/custom-bin"));
    assert_eq!(config.repo, "https://example.test/custom");
}

#[test]
fn absolute_state_directories_inside_the_fixed_root_are_preserved() {
    let home = tempfile::tempdir().unwrap();
    let custom = home.path().join("custom.yaml");
    let state = Config::state_dir(home.path());
    let references = state.join("absolute-references");
    let releases = state.join("absolute-releases");
    std::fs::write(
        &custom,
        format!(
            "references:\n  dir: {}\nreleases:\n  dir: {}\nbinary:\n  dir: relative-bin\n",
            references.display(),
            releases.display()
        ),
    )
    .unwrap();

    let config = Config::load(Some(&custom), home.path()).unwrap();

    assert_eq!(config.homedir, state);
    assert_eq!(config.references.dir, references);
    assert_eq!(config.releases.dir, releases);
    assert_eq!(config.binary.dir, PathBuf::from("relative-bin"));
}

#[test]
fn file_homedir_overrides_are_rejected() {
    for homedir in ["", "/", "../outside", "nested/other-state"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let custom = temp.path().join("custom.yaml");
        std::fs::write(&custom, format!("homedir: {homedir:?}\n")).unwrap();

        let error = Config::load(Some(&custom), &home).unwrap_err();

        assert!(
            error.to_string().contains("homedir"),
            "unexpected error for {homedir:?}: {error}"
        );
        assert!(!temp.path().join("outside").exists());
        assert!(!home.join("nested").exists());
    }

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let outside = temp.path().join("outside");
    let custom = temp.path().join("custom.yaml");
    std::fs::write(
        &custom,
        format!("homedir: {:?}\n", outside.to_string_lossy()),
    )
    .unwrap();

    assert!(Config::load(Some(&custom), &home).is_err());
    assert!(!outside.exists());
}

#[test]
fn matching_file_homedir_is_accepted_but_the_runtime_root_never_moves() {
    let home = tempfile::tempdir().unwrap();
    let state = Config::state_dir(home.path());
    let custom = home.path().join("custom.yaml");
    std::fs::write(&custom, format!("homedir: {:?}\n", state.to_string_lossy())).unwrap();

    let config = Config::load(Some(&custom), home.path()).unwrap();

    assert_eq!(config.homedir, state);
    assert_eq!(config.references.dir, state.join("references"));
    assert_eq!(config.releases.dir, state.join("releases"));
}

#[test]
fn state_directories_outside_the_fixed_root_are_rejected() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let outside = temp.path().join("outside");
    let custom = temp.path().join("custom.yaml");
    std::fs::write(
        &custom,
        format!(
            "references:\n  dir: {:?}\nreleases:\n  dir: ../outside-releases\n",
            outside.to_string_lossy()
        ),
    )
    .unwrap();

    let error = Config::load(Some(&custom), &home).unwrap_err();

    assert!(error.to_string().contains("state"), "{error}");
    assert!(!outside.exists());
    assert!(!home.join(".release-installer").exists());
}

#[test]
fn state_directory_symlink_escapes_are_rejected_before_any_write() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let state = Config::state_dir(&home);
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, state.join("references")).unwrap();
    let custom = temp.path().join("custom.yaml");
    std::fs::write(&custom, "references:\n  dir: references\n").unwrap();

    let error = Config::load(Some(&custom), &home).unwrap_err();

    assert!(error.to_string().contains("state"), "{error}");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn write_default_creates_the_selected_parent_with_go_compatible_permissions() {
    let home = tempfile::tempdir().unwrap();
    let selected = home.path().join("nested/state/release-installer.yaml");

    Config::write_default(&selected, home.path()).unwrap();

    assert!(selected.is_file());
    assert_eq!(
        std::fs::metadata(&selected).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let loaded = Config::load(Some(&selected), home.path()).unwrap();
    assert_eq!(loaded.homedir, home.path().join(".release-installer"));
    assert_eq!(
        loaded.references.dir,
        home.path().join(".release-installer/references")
    );
    assert_eq!(
        loaded.releases.dir,
        home.path().join(".release-installer/releases")
    );
}

#[test]
fn atomic_write_replaces_contents_and_applies_the_requested_mode() {
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("private/nested/value.txt");
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, b"old contents").unwrap();

    ri::fsutil::atomic_write(&destination, b"new contents", 0o640).unwrap();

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
