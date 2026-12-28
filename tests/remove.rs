use std::path::PathBuf;

use assert_cmd::Command;
use predicates::prelude::*;
use ri::config::Config;
use ri::definitions::Reference;
use ri::release::Release;

const VERSION: &str = "v1.2.3";

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    config: Config,
    config_path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = Config::defaults(&home);
        std::fs::create_dir_all(&config.references.dir).unwrap();
        let reference: Reference =
            serde_yaml::from_str(include_str!("fixtures/reference.yaml")).unwrap();
        std::fs::write(
            config.references.dir.join("hugo.yaml"),
            serde_yaml::to_string(&reference).unwrap(),
        )
        .unwrap();
        let config_path = temp.path().join("config.yaml");
        std::fs::write(
            &config_path,
            serde_yaml::to_string(&config).expect("failed to serialize test config"),
        )
        .unwrap();

        Self {
            _temp: temp,
            home,
            config,
            config_path,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::cargo_bin("ri").unwrap();
        command
            .env("HOME", &self.home)
            .arg("--config")
            .arg(&self.config_path);
        command
    }

    fn write_version(&self, version: &str, default: bool) -> Release {
        self.write_version_with_fields(version, default, "hugo", "")
    }

    fn write_version_with_fields(
        &self,
        version: &str,
        default: bool,
        binary: &str,
        link_name: &str,
    ) -> Release {
        let release = Release::new(&self.config, "hugo", version).unwrap();
        std::fs::create_dir_all(&release.paths.install_dir).unwrap();
        std::fs::create_dir_all(self.home.join("bin")).unwrap();
        let mut installed = release.installed.clone();
        installed.spec.os = "linux".to_owned();
        installed.spec.arch = "amd64".to_owned();
        installed.spec.path = self.home.join("bin").to_string_lossy().into_owned();
        installed.spec.binary = binary.to_owned();
        installed.spec.default = default;
        std::fs::write(
            &release.paths.version_file,
            serde_yaml::to_string(&installed).unwrap(),
        )
        .unwrap();
        let binary_path = self.binary_for(version, binary);
        std::fs::create_dir_all(binary_path.parent().unwrap()).unwrap();
        std::fs::write(binary_path, b"binary").unwrap();
        if default {
            std::fs::write(&release.paths.default_file, version).unwrap();
            let link = self.link_for(binary, link_name);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            if std::fs::symlink_metadata(&link).is_ok() {
                std::fs::remove_file(&link).unwrap();
            }
            std::os::unix::fs::symlink(self.binary_for(version, binary), link).unwrap();
        }

        Release::new(&self.config, "hugo", version).unwrap()
    }

    fn update_reference(&self, update: impl FnOnce(&mut Reference)) {
        let path = self.config.references.dir.join("hugo.yaml");
        let mut reference = ri::definitions::load_reference(&path).unwrap();
        update(&mut reference);
        std::fs::write(path, serde_yaml::to_string(&reference).unwrap()).unwrap();
    }

    fn install_dir(&self) -> PathBuf {
        self.config.releases.dir.join("hugo")
    }

    fn binary(&self, version: &str) -> PathBuf {
        self.binary_for(version, "hugo")
    }

    fn binary_for(&self, version: &str, binary: &str) -> PathBuf {
        self.home.join("bin").join(format!("{binary}_{version}"))
    }

    fn manifest(&self, version: &str) -> PathBuf {
        self.install_dir().join(format!("{version}.yaml"))
    }

    fn default_file(&self) -> PathBuf {
        self.install_dir().join("default")
    }

    fn link(&self) -> PathBuf {
        self.link_for("hugo", "")
    }

    fn link_for(&self, binary: &str, link_name: &str) -> PathBuf {
        let relative = if link_name.is_empty() {
            binary
        } else {
            link_name
        };
        self.home.join("bin").join(relative)
    }
}

#[test]
fn remove_deletes_a_non_default_version() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, false);
    let remove: fn(&Release, bool) -> ri::Result<()> = ri::remove::remove;

    remove(&release, false).unwrap();

    assert!(!fixture.binary(VERSION).exists());
    assert!(!fixture.manifest(VERSION).exists());
}

#[test]
fn remove_refuses_the_default_version_without_purge() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, true);

    let error = ri::remove::remove(&release, false).unwrap_err();

    assert!(matches!(
        error,
        ri::Error::InvalidInput(ref message) if message == "release is default"
    ));
    assert!(fixture.binary(VERSION).is_file());
    assert!(fixture.manifest(VERSION).is_file());
    assert_eq!(
        std::fs::read_to_string(fixture.default_file()).unwrap(),
        VERSION
    );
    assert_eq!(
        std::fs::read_link(fixture.link()).unwrap(),
        fixture.binary(VERSION)
    );
}

#[test]
fn purge_removes_the_default_binary_link_file_and_manifest() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, true);

    ri::remove::remove(&release, true).unwrap();

    assert!(!fixture.binary(VERSION).exists());
    assert!(!fixture.manifest(VERSION).exists());
    assert!(!fixture.default_file().exists());
    assert_eq!(
        std::fs::symlink_metadata(fixture.link())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn remove_ignores_an_already_missing_versioned_binary() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, false);
    std::fs::remove_file(fixture.binary(VERSION)).unwrap();

    ri::remove::remove(&release, false).unwrap();

    assert!(!fixture.manifest(VERSION).exists());
}

#[test]
fn purge_of_a_non_default_version_preserves_the_current_default() {
    let fixture = Fixture::new();
    fixture.write_version("v1.0.0", true);
    let other = fixture.write_version(VERSION, false);

    ri::remove::remove(&other, true).unwrap();

    assert!(!fixture.binary(VERSION).exists());
    assert!(!fixture.manifest(VERSION).exists());
    assert!(fixture.binary("v1.0.0").is_file());
    assert!(fixture.manifest("v1.0.0").is_file());
    assert_eq!(
        std::fs::read_to_string(fixture.default_file()).unwrap(),
        "v1.0.0"
    );
    assert_eq!(
        std::fs::read_link(fixture.link()).unwrap(),
        fixture.binary("v1.0.0")
    );
}

#[test]
fn purge_refuses_to_remove_an_unmanaged_default_link() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, true);
    std::fs::remove_file(fixture.link()).unwrap();
    std::fs::write(fixture.link(), b"do-not-touch").unwrap();

    let error = ri::remove::remove(&release, true).unwrap_err();

    assert!(error.to_string().contains("unmanaged"), "{error}");
    assert_eq!(std::fs::read(fixture.link()).unwrap(), b"do-not-touch");
    assert!(fixture.binary(VERSION).is_file());
    assert!(fixture.manifest(VERSION).is_file());
    assert!(fixture.default_file().is_file());
}

#[test]
fn failed_binary_removal_preserves_the_manifest() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, false);
    std::fs::remove_file(fixture.binary(VERSION)).unwrap();
    std::fs::create_dir(fixture.binary(VERSION)).unwrap();

    assert!(ri::remove::remove(&release, false).is_err());

    assert!(fixture.manifest(VERSION).is_file());
}

#[test]
fn unsafe_reference_binary_is_rejected_before_any_removal() {
    let fixture = Fixture::new();
    fixture.write_version(VERSION, false);
    fixture.update_reference(|reference| reference.spec.file.binary = "../outside".to_owned());
    let release = Release::new(&fixture.config, "hugo", VERSION).unwrap();

    assert!(ri::remove::remove(&release, false).is_err());

    assert!(fixture.binary(VERSION).is_file());
    assert!(fixture.manifest(VERSION).is_file());
}

#[test]
fn remove_rejects_a_symlinked_binary_parent_outside_the_link_base() {
    let fixture = Fixture::new();
    fixture.update_reference(|reference| reference.spec.file.binary = "nested/hugo".to_owned());
    let release = fixture.write_version_with_fields(VERSION, false, "nested/hugo", "");
    let nested = fixture.home.join("bin/nested");
    let outside = fixture.home.join("outside-binary");
    std::fs::remove_dir_all(&nested).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let outside_binary = outside.join(format!("hugo_{VERSION}"));
    std::fs::write(&outside_binary, b"outside-binary").unwrap();
    std::os::unix::fs::symlink(&outside, &nested).unwrap();

    let error = ri::remove::remove(&release, false).unwrap_err();

    assert!(error.to_string().contains("escapes"), "{error}");
    assert_eq!(std::fs::read(outside_binary).unwrap(), b"outside-binary");
    assert!(fixture.manifest(VERSION).is_file());
}

#[test]
fn purge_rejects_a_symlinked_link_parent_outside_the_link_base() {
    let fixture = Fixture::new();
    fixture.update_reference(|reference| reference.spec.file.link = "nested/hugo".to_owned());
    let release = fixture.write_version_with_fields(VERSION, true, "hugo", "nested/hugo");
    let nested = fixture.home.join("bin/nested");
    let outside = fixture.home.join("outside-link");
    std::fs::remove_dir_all(&nested).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let outside_link = outside.join("hugo");
    std::os::unix::fs::symlink(fixture.binary(VERSION), &outside_link).unwrap();
    std::os::unix::fs::symlink(&outside, &nested).unwrap();

    let error = ri::remove::remove(&release, true).unwrap_err();

    assert!(error.to_string().contains("escapes"), "{error}");
    assert_eq!(
        std::fs::read_link(outside_link).unwrap(),
        fixture.binary(VERSION)
    );
    assert!(fixture.binary(VERSION).is_file());
    assert!(fixture.manifest(VERSION).is_file());
    assert!(fixture.default_file().is_file());
}

#[test]
fn clean_preflights_default_refusal_before_deleting_any_version() {
    let fixture = Fixture::new();
    fixture.write_version("v1.0.0", false);
    fixture.write_version(VERSION, true);

    fixture
        .command()
        .args(["clean", "hugo"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("release is default"));

    assert!(fixture.binary("v1.0.0").is_file());
    assert!(fixture.manifest("v1.0.0").is_file());
    assert!(fixture.binary(VERSION).is_file());
    assert!(fixture.manifest(VERSION).is_file());
    assert_eq!(
        std::fs::read_to_string(fixture.default_file()).unwrap(),
        VERSION
    );
    assert_eq!(
        std::fs::read_link(fixture.link()).unwrap(),
        fixture.binary(VERSION)
    );
}

#[test]
fn clean_with_a_version_and_remove_alias_remove_only_that_version() {
    let fixture = Fixture::new();
    fixture.write_version("v1.0.0", false);
    fixture.write_version(VERSION, false);

    fixture
        .command()
        .args(["clean", "hugo", "--version", "v1.0.0"])
        .assert()
        .success();

    assert!(!fixture.manifest("v1.0.0").exists());
    assert!(fixture.manifest(VERSION).is_file());

    fixture
        .command()
        .args(["remove", "hugo", "-v", VERSION])
        .assert()
        .success();

    assert!(!fixture.manifest(VERSION).exists());
}

#[test]
fn clean_without_a_version_iterates_over_installed_versions() {
    let fixture = Fixture::new();
    fixture.write_version("v1.0.0", false);
    fixture.write_version(VERSION, false);

    fixture.command().args(["clean", "hugo"]).assert().success();

    assert!(!fixture.manifest("v1.0.0").exists());
    assert!(!fixture.manifest(VERSION).exists());
}

#[test]
fn clean_without_release_is_a_usage_error() {
    let fixture = Fixture::new();
    let release = fixture.write_version(VERSION, false);
    let binary_before = std::fs::read(fixture.binary(VERSION)).unwrap();
    let manifest_before = std::fs::read(&release.paths.version_file).unwrap();

    fixture
        .command()
        .arg("clean")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("Usage:"))
        .stderr(predicate::str::contains("<RELEASE>"))
        .stderr(predicate::str::contains("required"));

    assert_eq!(
        std::fs::read(fixture.binary(VERSION)).unwrap(),
        binary_before
    );
    assert_eq!(
        std::fs::read(&release.paths.version_file).unwrap(),
        manifest_before
    );
}
