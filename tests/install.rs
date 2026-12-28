use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use clap::Parser;
use predicates::prelude::*;
use ri::config::Config;
use ri::definitions::{Reference, load_installed};
use ri::install::{InstallOptions, install};
use ri::release::Release;

const VERSION: &str = "v1.2.3";
const BINARY_MODE: u32 = 0o750;

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
    config: Config,
    config_path: PathBuf,
}

impl Fixture {
    fn new(base_url: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = Config::defaults(&home);
        std::fs::create_dir_all(&config.references.dir).unwrap();
        let config_path = temp.path().join("config.yaml");
        std::fs::write(
            &config_path,
            serde_yaml::to_string(&config).expect("failed to serialize test config"),
        )
        .unwrap();

        let fixture = Self {
            _temp: temp,
            home,
            config,
            config_path,
        };
        fixture.update_reference(|reference| {
            reference.spec.file.url = format!("{base_url}/{{{{ .Version }}}}");
            reference.spec.file.src = "hugo_{{ .Version }}_{{ .Os }}_{{ .Arch }}".to_owned();
            reference.spec.file.binary = "hugo".to_owned();
            reference.spec.file.mode = "file".to_owned();
            reference.spec.file.binary_path = ".".to_owned();
            reference.spec.file.link = String::new();
            reference.spec.checksum.check = false;
            reference.spec.checksum.url = format!("{base_url}/{{{{ .Version }}}}");
            reference.spec.checksum.file = "hugo_{{ .Version }}_SHA256SUMS.txt".to_owned();
            reference.spec.checksum.format = "sha256".to_owned();
        });
        fixture
    }

    fn update_reference(&self, update: impl FnOnce(&mut Reference)) {
        let path = self.config.references.dir.join("hugo.yaml");
        let mut reference = ri::definitions::load_reference(&path).unwrap_or_else(|_| {
            serde_yaml::from_str(include_str!("fixtures/reference.yaml")).unwrap()
        });
        update(&mut reference);
        std::fs::write(path, serde_yaml::to_string(&reference).unwrap()).unwrap();
    }

    fn release(&self) -> Release {
        Release::new(&self.config, "hugo", VERSION).unwrap()
    }

    fn options(&self) -> InstallOptions {
        InstallOptions {
            os: "linux".to_owned(),
            arch: "amd64".to_owned(),
            path: self.home.join("bin"),
            default: false,
            force: false,
        }
    }

    fn asset_name() -> String {
        format!("hugo_{VERSION}_linux_amd64")
    }

    fn asset_path() -> String {
        format!("/{VERSION}/{}", Self::asset_name())
    }

    fn versioned_binary(&self, release: &Release) -> PathBuf {
        let base = if release.installed.spec.path.is_empty() {
            self.home.join("bin")
        } else {
            PathBuf::from(&release.installed.spec.path)
        };
        base.join(format!("hugo_{VERSION}"))
    }

    fn manifest_bytes(&self, release: &Release) -> Vec<u8> {
        let mut installed = release.installed.clone();
        installed.spec.os = "linux".to_owned();
        installed.spec.arch = "amd64".to_owned();
        installed.spec.path = self.home.join("bin").to_string_lossy().into_owned();
        installed.spec.binary = "hugo".to_owned();
        installed.spec.default = false;
        serde_yaml::to_string(&installed).unwrap().into_bytes()
    }

    fn write_existing(&self, release: &Release, binary: &[u8], manifest: &[u8]) {
        std::fs::create_dir_all(&release.paths.install_dir).unwrap();
        let binary_path = self.versioned_binary(release);
        std::fs::create_dir_all(binary_path.parent().unwrap()).unwrap();
        std::fs::write(binary_path, binary).unwrap();
        std::fs::write(&release.paths.version_file, manifest).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::cargo_bin("ri").unwrap();
        command
            .env("HOME", &self.home)
            .arg("--config")
            .arg(&self.config_path);
        command
    }
}

async fn mock_asset(server: &httpmock::MockServer, status: u16, body: &'static [u8]) {
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(Fixture::asset_path());
            then.status(status).body(body);
        })
        .await;
}

#[tokio::test]
async fn successful_file_install_swaps_binary_manifest_and_default_link() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(Fixture::asset_path());
            then.status(200).body(b"new-binary".as_slice());
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    let binary = fixture.versioned_binary(&release);
    assert_eq!(std::fs::read(&binary).unwrap(), b"new-binary");
    assert_eq!(
        std::fs::metadata(&binary).unwrap().permissions().mode() & 0o777,
        BINARY_MODE
    );
    assert_eq!(
        std::fs::metadata(&release.paths.install_dir)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o750
    );
    let installed = load_installed(&release.paths.version_file).unwrap();
    assert_eq!(installed.spec.version, VERSION);
    assert_eq!(installed.spec.os, "linux");
    assert_eq!(installed.spec.arch, "amd64");
    assert_eq!(installed.spec.binary, "hugo");
    assert_eq!(
        installed.spec.path,
        fixture.home.join("bin").to_string_lossy()
    );
    assert!(installed.spec.default);
    assert_eq!(
        std::fs::read_to_string(&release.paths.default_file).unwrap(),
        VERSION
    );
    assert_eq!(
        std::fs::read_link(fixture.home.join("bin/hugo")).unwrap(),
        binary
    );
    assert_no_transaction_artifacts(&release.paths.install_dir);
    mock.assert_async().await;
}

#[tokio::test]
async fn checksum_mismatch_preserves_the_existing_installation() {
    let server = httpmock::MockServer::start_async().await;
    let asset_mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(Fixture::asset_path());
            then.status(200).body(b"new-binary".as_slice());
        })
        .await;
    let checksum_mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(format!("/{VERSION}/hugo_{VERSION}_SHA256SUMS.txt"));
            then.status(200)
                .body(format!("{}  {}\n", "0".repeat(64), Fixture::asset_name()));
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    fixture.update_reference(|reference| reference.spec.checksum.check = true);
    let mut release = fixture.release();
    let original_manifest = fixture.manifest_bytes(&release);
    fixture.write_existing(&release, b"known-good-binary", &original_manifest);
    let mut options = fixture.options();
    options.force = true;

    let error = install(&mut release, &options, &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("checksum"), "{error}");
    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"known-good-binary"
    );
    assert_eq!(
        std::fs::read(&release.paths.version_file).unwrap(),
        original_manifest
    );
    assert_no_transaction_artifacts(&release.paths.install_dir);
    asset_mock.assert_async().await;
    checksum_mock.assert_async().await;
}

#[tokio::test]
async fn failed_download_during_reinstall_preserves_binary_and_manifest_byte_for_byte() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(Fixture::asset_path());
            then.status(503).body(b"unavailable".as_slice());
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let original_manifest = fixture.manifest_bytes(&release);
    fixture.write_existing(&release, b"known-good-binary", &original_manifest);
    let mut options = fixture.options();
    options.force = true;

    let result = install(&mut release, &options, &fixture.home).await;

    assert!(matches!(result, Err(ri::Error::Http(_))));
    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"known-good-binary"
    );
    assert_eq!(
        std::fs::read(&release.paths.version_file).unwrap(),
        original_manifest
    );
    assert_no_transaction_artifacts(&release.paths.install_dir);
    mock.assert_async().await;
}

#[tokio::test]
async fn no_force_default_activation_updates_the_existing_manifest_without_downloading() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    let mut release = fixture.release();
    let original_manifest = fixture.manifest_bytes(&release);
    fixture.write_existing(&release, b"known-good-binary", &original_manifest);
    let mut options = fixture.options();
    options.default = true;
    options.force = false;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"known-good-binary"
    );
    let installed = load_installed(&release.paths.version_file).unwrap();
    assert!(installed.spec.default, "existing manifest remained stale");
    assert!(release.installed.spec.default);
    assert_eq!(
        std::fs::read_to_string(&release.paths.default_file).unwrap(),
        VERSION
    );
    assert_eq!(
        std::fs::read_link(fixture.home.join("bin/hugo")).unwrap(),
        fixture.versioned_binary(&release)
    );
    assert_no_transaction_artifacts(&release.paths.install_dir);
}

#[tokio::test]
async fn missing_destination_parent_is_created_for_the_default_link() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.path = fixture.home.join("missing/nested/bin");
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    let link = options.path.join("hugo");
    assert!(link.parent().unwrap().is_dir());
    assert_eq!(
        std::fs::read_link(link).unwrap(),
        fixture.versioned_binary(&release)
    );
}

#[tokio::test]
async fn home_expansion_and_platform_mapping_are_applied() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(format!("/{VERSION}/hugo_{VERSION}_darwin_armv7"));
            then.status(200).body(b"mapped-binary".as_slice());
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.os = "darwin".to_owned();
    options.arch = "arm".to_owned();
    options.path = PathBuf::from("~/mapped/bin");
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    let installed = load_installed(&release.paths.version_file).unwrap();
    assert_eq!(installed.spec.os, "darwin");
    assert_eq!(installed.spec.arch, "armv7");
    assert_eq!(
        installed.spec.path,
        fixture.home.join("mapped/bin").to_string_lossy()
    );
    assert_eq!(
        std::fs::read_link(fixture.home.join("mapped/bin/hugo")).unwrap(),
        fixture.versioned_binary(&release)
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn managed_broken_symlink_is_replaced_using_symlink_metadata() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let old_version = "v0.9.0";
    let old_release = Release::new(&fixture.config, "hugo", old_version).unwrap();
    std::fs::create_dir_all(&old_release.paths.install_dir).unwrap();
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let mut old_installed = old_release.installed.clone();
    old_installed.spec.os = "linux".to_owned();
    old_installed.spec.arch = "amd64".to_owned();
    old_installed.spec.path = fixture.home.join("bin").to_string_lossy().into_owned();
    old_installed.spec.binary = "hugo".to_owned();
    std::fs::write(
        &old_release.paths.version_file,
        serde_yaml::to_string(&old_installed).unwrap(),
    )
    .unwrap();
    let broken_target = fixture.home.join("bin").join(format!("hugo_{old_version}"));
    let link = fixture.home.join("bin/hugo");
    symlink(&broken_target, &link).unwrap();
    assert!(!link.exists());
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_link(link).unwrap(),
        fixture.versioned_binary(&release)
    );
    assert_eq!(
        std::fs::read_to_string(&release.paths.default_file).unwrap(),
        VERSION
    );
}

#[tokio::test]
async fn unmanaged_existing_symlink_is_refused_without_touching_its_target() {
    let server = httpmock::MockServer::start_async().await;
    let fixture = Fixture::new(&server.base_url());
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let outside = fixture.home.join("outside");
    std::fs::write(&outside, b"do-not-touch").unwrap();
    let link = fixture.home.join("bin/hugo");
    symlink(&outside, &link).unwrap();
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    let error = install(&mut release, &options, &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("unmanaged"), "{error}");
    assert_eq!(std::fs::read_link(link).unwrap(), outside);
    assert_eq!(
        std::fs::read(fixture.home.join("outside")).unwrap(),
        b"do-not-touch"
    );
    assert!(!fixture.versioned_binary(&release).exists());
    assert!(!release.paths.version_file.exists());
}

#[tokio::test]
async fn unmanaged_symlink_inside_the_install_dir_is_refused() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let release = fixture.release();
    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let target = release.paths.install_dir.join("unmanaged_binary");
    std::fs::write(&target, b"do-not-touch").unwrap();
    let link = fixture.home.join("bin/hugo");
    symlink(&target, &link).unwrap();
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    let error = install(&mut release, &options, &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("unmanaged"), "{error}");
    assert_eq!(std::fs::read_link(link).unwrap(), target);
    assert_eq!(
        std::fs::read(release.paths.install_dir.join("unmanaged_binary")).unwrap(),
        b"do-not-touch"
    );
    assert!(!release.paths.version_file.exists());
}

#[tokio::test]
async fn broken_planned_target_without_binary_or_manifest_is_refused() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let target = fixture.versioned_binary(&release);
    let link = fixture.home.join("bin/hugo");
    symlink(&target, &link).unwrap();
    assert!(!target.exists());
    assert!(!release.paths.version_file.exists());
    let mut options = fixture.options();
    options.default = true;

    let error = install(&mut release, &options, &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("unmanaged"), "{error}");
    assert_eq!(std::fs::read_link(link).unwrap(), target);
    assert!(!target.exists());
    assert!(!release.paths.version_file.exists());
}

#[tokio::test]
async fn nested_binary_prefix_without_exact_versioned_path_is_refused() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let nested = release.paths.install_dir.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let target = nested.join("hugo_v9.9.9");
    std::fs::write(&target, b"do-not-touch").unwrap();
    let link = fixture.home.join("bin/hugo");
    symlink(&target, &link).unwrap();
    let mut options = fixture.options();
    options.default = true;

    let error = install(&mut release, &options, &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("unmanaged"), "{error}");
    assert_eq!(std::fs::read_link(link).unwrap(), target);
    assert_eq!(std::fs::read(target).unwrap(), b"do-not-touch");
    assert!(!release.paths.version_file.exists());
}

#[tokio::test]
async fn existing_canonical_binary_at_the_exact_planned_path_is_managed() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let target = fixture.versioned_binary(&release);
    std::fs::write(&target, b"known-good-binary").unwrap();
    let link = fixture.home.join("bin/hugo");
    symlink(&target, &link).unwrap();
    let mut options = fixture.options();
    options.default = true;
    options.force = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    assert_eq!(std::fs::read_link(link).unwrap(), target);
    assert_eq!(std::fs::read(target).unwrap(), b"new-binary");
    assert!(release.paths.version_file.is_file());
}

#[tokio::test]
async fn existing_canonical_previous_version_at_the_expected_parent_is_managed() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let target = fixture.home.join("bin").join("hugo_v0.9.0");
    std::fs::write(&target, b"known-good-binary").unwrap();
    let link = fixture.home.join("bin/hugo");
    symlink(&target, &link).unwrap();
    let mut options = fixture.options();
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_link(link).unwrap(),
        fixture.versioned_binary(&release)
    );
    assert_eq!(std::fs::read(target).unwrap(), b"known-good-binary");
}

#[tokio::test]
async fn non_symlink_at_the_default_link_is_refused() {
    let server = httpmock::MockServer::start_async().await;
    let fixture = Fixture::new(&server.base_url());
    std::fs::create_dir_all(fixture.home.join("bin")).unwrap();
    let link = fixture.home.join("bin/hugo");
    std::fs::write(&link, b"unmanaged-file").unwrap();
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    let error = install(&mut release, &options, &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("not a symlink"), "{error}");
    assert_eq!(std::fs::read(link).unwrap(), b"unmanaged-file");
    assert!(!release.paths.version_file.exists());
}

#[tokio::test]
async fn archive_mode_installs_the_selected_binary() {
    let server = httpmock::MockServer::start_async().await;
    let archive = tar_gz_with_binary(b"archived-binary");
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(format!("/{VERSION}/hugo.tar.gz"));
            then.status(200).body(archive);
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    fixture.update_reference(|reference| {
        reference.spec.file.mode = "archive".to_owned();
        reference.spec.file.src = "hugo.tar.gz".to_owned();
    });
    let mut release = fixture.release();

    install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap();

    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"archived-binary"
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn pkg_mode_installs_the_binary_from_a_local_xar_odc_http_fixture() {
    let server = httpmock::MockServer::start_async().await;
    let package = xar_odc_with_binary(b"package-binary");
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(format!("/{VERSION}/hugo.pkg"));
            then.status(200).body(package);
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    fixture.update_reference(|reference| {
        reference.spec.file.mode = "pkg".to_owned();
        reference.spec.file.src = "hugo.pkg".to_owned();
    });
    let mut release = fixture.release();

    install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap();

    let binary = fixture.versioned_binary(&release);
    assert_eq!(std::fs::read(&binary).unwrap(), b"package-binary");
    assert_eq!(
        std::fs::metadata(binary).unwrap().permissions().mode() & 0o777,
        BINARY_MODE
    );
    assert_eq!(
        load_installed(&release.paths.version_file)
            .unwrap()
            .spec
            .binary,
        "hugo"
    );
    mock.assert_async().await;
}

#[tokio::test]
async fn install_cli_dispatches_and_prints_success_only_after_installation() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(Fixture::asset_path());
            then.status(200).body(b"cli-binary".as_slice());
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    let release = fixture.release();

    fixture
        .command()
        .args(["install", "hugo", "--version", VERSION, "--os", "linux"])
        .args(["--arch", "amd64", "--default"])
        .arg("--path")
        .arg(fixture.home.join("bin"))
        .assert()
        .success()
        .stdout(predicate::str::contains("✓ Release installed\n"))
        .stderr("");

    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"cli-binary"
    );
    assert!(release.paths.version_file.is_file());
    mock.assert_async().await;
}

#[tokio::test]
async fn install_cli_uses_documented_path_and_api_version_defaults() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path(format!("/{VERSION}/hugo_{VERSION}_linux_amd64"));
            then.status(200)
                .body(b"documented-default-binary".as_slice());
        })
        .await;
    let fixture = Fixture::new(&server.base_url());
    let release = fixture.release();

    fixture
        .command()
        .args(["install", "hugo", "--version", VERSION])
        .args(["--os", "linux", "--arch", "amd64"])
        .assert()
        .success()
        .stdout(predicate::str::contains("»   Default: false\n"))
        .stdout(predicate::str::contains("» Creating symlink:"))
        .stdout(predicate::str::contains("✓ Release installed\n"))
        .stderr("");

    let installed = load_installed(&release.paths.version_file).unwrap();
    assert_eq!(installed.api_version, "install/v1");
    assert_eq!(installed.spec.os, "linux");
    assert_eq!(installed.spec.arch, "amd64");
    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"documented-default-binary"
    );
    mock.assert_async().await;
}

#[test]
fn install_cli_preserves_short_flags_and_defaults() {
    let cli = ri::cli::Cli::try_parse_from([
        "ri",
        "install",
        "hugo",
        "-v",
        VERSION,
        "-o",
        "windows",
        "-a",
        "386",
        "-p",
        "~/custom",
        "-d",
        "-f",
        "--apiVersion",
        "release/v1",
    ])
    .unwrap();
    match cli.command {
        ri::cli::Commands::Install(args) => {
            assert_eq!(args.release, "hugo");
            assert_eq!(args.version, VERSION);
            assert_eq!(args.os, "windows");
            assert_eq!(args.arch, "386");
            assert_eq!(args.path, Some(PathBuf::from("~/custom")));
            assert_eq!(args.api_version, "release/v1");
            assert!(args.default);
            assert!(args.force);
        }
        _ => panic!("expected install command"),
    }

    let cli = ri::cli::Cli::try_parse_from(["ri", "install", "hugo", "-v", VERSION]).unwrap();
    match cli.command {
        ri::cli::Commands::Install(args) => {
            assert_eq!(args.os, ri::platform::host_os());
            assert_eq!(args.arch, ri::platform::host_arch());
            assert_eq!(args.api_version, "install/v1");
            assert_eq!(args.path, None, "the configuration provides the default");
            assert!(!args.default);
            assert!(!args.force);
        }
        _ => panic!("expected install command"),
    }
}

#[test]
fn install_cli_requires_a_version() {
    let fixture = Fixture::new("http://127.0.0.1:9");

    fixture
        .command()
        .args(["install", "hugo", "--os", "linux", "--arch", "amd64"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--version"))
        .stderr(predicate::str::contains("required"));
}

#[test]
fn failed_copy_preserves_the_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("missing-source");
    let destination = dir.path().join("installed-binary");
    std::fs::write(&destination, b"known-good-binary").unwrap();

    assert!(ri::fsutil::copy_atomic(&source, &destination, 0o600).is_err());
    assert_eq!(std::fs::read(&destination).unwrap(), b"known-good-binary");
}

#[tokio::test]
async fn nested_non_empty_link_install_uses_the_effective_link_layout() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"nested-link-binary").await;
    let fixture = Fixture::new(&server.base_url());
    fixture.update_reference(|reference| reference.spec.file.link = "nested/hugo-link".to_owned());
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    let binary = fixture
        .home
        .join("bin/nested")
        .join(format!("hugo-link_{VERSION}"));
    assert_eq!(std::fs::read(&binary).unwrap(), b"nested-link-binary");
    assert_eq!(
        std::fs::read_link(fixture.home.join("bin/nested/hugo-link")).unwrap(),
        binary
    );
    assert!(
        !fixture
            .home
            .join("bin")
            .join(format!("hugo_{VERSION}"))
            .exists()
    );
}

#[tokio::test]
async fn go_nested_link_installation_can_be_upgraded_and_purged() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"new-nested-binary").await;
    let fixture = Fixture::new(&server.base_url());
    fixture.update_reference(|reference| reference.spec.file.link = "nested/hugo-link".to_owned());
    let old_version = "v0.9.0";
    let old_release = Release::new(&fixture.config, "hugo", old_version).unwrap();
    let nested = fixture.home.join("bin/nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir_all(&old_release.paths.install_dir).unwrap();
    let old_binary = nested.join(format!("hugo-link_{old_version}"));
    std::fs::write(&old_binary, b"old-go-binary").unwrap();
    let mut old_installed = old_release.installed.clone();
    old_installed.spec.os = "linux".to_owned();
    old_installed.spec.arch = "amd64".to_owned();
    old_installed.spec.path = fixture.home.join("bin").to_string_lossy().into_owned();
    old_installed.spec.binary = "hugo".to_owned();
    old_installed.spec.default = true;
    std::fs::write(
        &old_release.paths.version_file,
        serde_yaml::to_string(&old_installed).unwrap(),
    )
    .unwrap();
    std::fs::write(&old_release.paths.default_file, old_version).unwrap();
    std::os::unix::fs::symlink(&old_binary, nested.join("hugo-link")).unwrap();
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;

    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    let new_binary = nested.join(format!("hugo-link_{VERSION}"));
    assert_eq!(std::fs::read(&new_binary).unwrap(), b"new-nested-binary");
    assert_eq!(
        std::fs::read_link(nested.join("hugo-link")).unwrap(),
        new_binary
    );

    ri::remove::remove(&old_release, false).unwrap();
    assert!(!old_binary.exists());
    assert!(!old_release.paths.version_file.exists());
    assert!(new_binary.is_file());

    ri::remove::remove(&release, true).unwrap();
    assert!(!new_binary.exists());
    assert!(!release.paths.version_file.exists());
    assert!(!release.paths.default_file.exists());
    assert!(std::fs::symlink_metadata(nested.join("hugo-link")).is_err());
}

#[tokio::test]
async fn no_force_rejects_a_binary_without_its_manifest() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"must-not-replace").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let binary = fixture.versioned_binary(&release);
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"partial-binary").unwrap();

    let error = install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("--force"), "{error}");
    assert_eq!(std::fs::read(binary).unwrap(), b"partial-binary");
    assert!(!release.paths.version_file.exists());
}

#[tokio::test]
async fn no_force_rejects_a_manifest_without_its_binary() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"must-not-install").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let manifest = fixture.manifest_bytes(&release);
    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    std::fs::write(&release.paths.version_file, &manifest).unwrap();

    let error = install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("--force"), "{error}");
    assert_eq!(
        std::fs::read(&release.paths.version_file).unwrap(),
        manifest
    );
    assert!(!fixture.versioned_binary(&release).exists());
}

#[tokio::test]
async fn no_force_rejects_a_mismatched_manifest_instead_of_reusing_it() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    let mut release = fixture.release();
    let mut installed = release.installed.clone();
    installed.spec.os = "linux".to_owned();
    installed.spec.arch = "amd64".to_owned();
    installed.spec.path = fixture.home.join("bin").to_string_lossy().into_owned();
    installed.spec.binary = "hugo".to_owned();
    installed.spec.path = fixture
        .home
        .join("different-bin")
        .to_string_lossy()
        .into_owned();
    let manifest = serde_yaml::to_string(&installed).unwrap().into_bytes();
    fixture.write_existing(&release, b"known-good-binary", &manifest);

    let error = install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("does not match"), "{error}");
    assert_eq!(
        std::fs::read(fixture.versioned_binary(&release)).unwrap(),
        b"known-good-binary"
    );
    assert_eq!(
        std::fs::read(&release.paths.version_file).unwrap(),
        manifest
    );
}

#[tokio::test]
async fn no_force_rejects_a_symlinked_binary_even_when_its_target_is_a_file() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    let mut release = fixture.release();
    let manifest = fixture.manifest_bytes(&release);
    let binary = fixture.versioned_binary(&release);
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::create_dir_all(&release.paths.install_dir).unwrap();
    let target = fixture.home.join("symlink-target");
    std::fs::write(&target, b"target-binary").unwrap();
    symlink(&target, &binary).unwrap();
    std::fs::write(&release.paths.version_file, &manifest).unwrap();

    let error = install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("regular file"), "{error}");
    assert_eq!(std::fs::read_link(binary).unwrap(), target);
    assert_eq!(
        std::fs::read(&release.paths.version_file).unwrap(),
        manifest
    );
}

#[tokio::test]
async fn first_install_without_a_default_flag_activates_the_implicit_default() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"implicit-default-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();

    install(&mut release, &fixture.options(), &fixture.home)
        .await
        .unwrap();

    let binary = fixture.versioned_binary(&release);
    assert!(
        load_installed(&release.paths.version_file)
            .unwrap()
            .spec
            .default
    );
    assert_eq!(
        std::fs::read_to_string(&release.paths.default_file).unwrap(),
        VERSION
    );
    assert_eq!(
        std::fs::read_link(fixture.home.join("bin/hugo")).unwrap(),
        binary
    );
}

#[tokio::test]
async fn reused_default_install_without_flag_does_not_claim_link_activation() {
    let server = httpmock::MockServer::start_async().await;
    mock_asset(&server, 200, b"reused-binary").await;
    let fixture = Fixture::new(&server.base_url());
    let mut release = fixture.release();
    let mut options = fixture.options();
    options.default = true;
    install(&mut release, &options, &fixture.home)
        .await
        .unwrap();

    fixture
        .command()
        .args([
            "install",
            "hugo",
            "--version",
            VERSION,
            "--os",
            "linux",
            "--arch",
            "amd64",
            "--path",
        ])
        .arg(fixture.home.join("bin"))
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "This version is already installed",
        ))
        .stdout(predicate::str::contains("Creating symlink").not());
}

fn assert_no_transaction_artifacts(install_dir: &Path) {
    let leftovers: Vec<_> = std::fs::read_dir(install_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .filter(|name| name.to_string_lossy().starts_with(".ri-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "transaction artifacts remain: {leftovers:?}"
    );
}

fn tar_gz_with_binary(contents: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Regular);
    header.set_mode(0o750);
    header.set_size(contents.len() as u64);
    header.set_cksum();
    builder
        .append_data(&mut header, "./hugo", contents)
        .unwrap();
    builder.into_inner().unwrap().finish().unwrap()
}

fn xar_odc_with_binary(contents: &[u8]) -> Vec<u8> {
    let mut payload = Vec::new();
    write_odc_entry(&mut payload, "nested/hugo", contents, 0o100750);
    write_odc_entry(&mut payload, "TRAILER!!!", b"", 0);

    let toc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <xar><toc><file id=\"1\"><data>\
         <encoding style=\"application/octet-stream\"/>\
         <length>{0}</length><offset>0</offset><size>{0}</size>\
         </data><name>Payload</name><type>file</type></file></toc></xar>",
        payload.len()
    );
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(toc.as_bytes()).unwrap();
    let compressed_toc = encoder.finish().unwrap();

    let mut package = Vec::new();
    package.extend_from_slice(b"xar!");
    package.extend_from_slice(&28u16.to_be_bytes());
    package.extend_from_slice(&1u16.to_be_bytes());
    package.extend_from_slice(&(compressed_toc.len() as u64).to_be_bytes());
    package.extend_from_slice(&(toc.len() as u64).to_be_bytes());
    package.extend_from_slice(&0u32.to_be_bytes());
    package.extend_from_slice(&compressed_toc);
    package.extend_from_slice(&payload);
    package
}

fn write_odc_entry(buffer: &mut Vec<u8>, name: &str, contents: &[u8], mode: u32) {
    let mut name_with_nul = name.as_bytes().to_vec();
    name_with_nul.push(0);
    let header_start = buffer.len();
    buffer.extend_from_slice(b"070707");
    buffer.extend_from_slice(octal(0, 6).as_bytes());
    buffer.extend_from_slice(octal(0, 6).as_bytes());
    buffer.extend_from_slice(octal(u64::from(mode), 6).as_bytes());
    buffer.extend_from_slice(octal(0, 6).as_bytes());
    buffer.extend_from_slice(octal(0, 6).as_bytes());
    buffer.extend_from_slice(octal(1, 6).as_bytes());
    buffer.extend_from_slice(octal(0, 6).as_bytes());
    buffer.extend_from_slice(octal(0, 11).as_bytes());
    buffer.extend_from_slice(octal(name_with_nul.len() as u64, 6).as_bytes());
    buffer.extend_from_slice(octal(contents.len() as u64, 11).as_bytes());
    assert_eq!(buffer.len() - header_start, 76);
    buffer.extend_from_slice(&name_with_nul);
    buffer.extend_from_slice(contents);
}

fn octal(value: u64, width: usize) -> String {
    format!("{value:0width$o}", width = width)
}
