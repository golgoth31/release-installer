//! Regressions against the Go implementation, using published definitions and Go-written state.

mod common;

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use common::{definitions_archive, reference_yaml};
use predicates::prelude::*;
use predicates::str::contains;
use ri::config::Config;

const PUBLISHED: [(&str, &str); 6] = [
    (
        "age-keygen.yaml",
        include_str!("fixtures/published/age-keygen.yaml"),
    ),
    ("helm.yaml", include_str!("fixtures/published/helm.yaml")),
    ("hugo.yaml", include_str!("fixtures/published/hugo.yaml")),
    (
        "pulumi.yaml",
        include_str!("fixtures/published/pulumi.yaml"),
    ),
    (
        "pulumi-language-go.yaml",
        include_str!("fixtures/published/pulumi-language-go.yaml"),
    ),
    (
        "pulumi-watch.yaml",
        include_str!("fixtures/published/pulumi-watch.yaml"),
    ),
];

struct Fixture {
    _temp: tempfile::TempDir,
    home: PathBuf,
}

impl Fixture {
    /// Uses the default configuration path, as a real user does.
    fn new(repo: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        // Canonical, because macOS temporary directories live behind a symlink.
        let home = temp.path().canonicalize().unwrap().join("home");
        let fixture = Self { _temp: temp, home };
        std::fs::create_dir_all(fixture.references()).unwrap();
        fixture.write_config(&format!("references:\n  repo: {repo}\n"));
        fixture
    }

    fn state(&self) -> PathBuf {
        Config::state_dir(&self.home)
    }

    fn references(&self) -> PathBuf {
        self.state().join("references")
    }

    fn installed(&self, name: &str) -> PathBuf {
        self.state().join("releases").join(name)
    }

    fn bin(&self) -> PathBuf {
        self.home.join("bin")
    }

    fn config_file(&self) -> PathBuf {
        self.state().join("release-installer.yaml")
    }

    fn write_config(&self, contents: &str) {
        std::fs::write(self.config_file(), contents).unwrap();
    }

    fn write_reference(&self, name: &str, base: &str) {
        std::fs::write(
            self.references().join(format!("{name}.yaml")),
            reference_yaml(name, "owner", name, base),
        )
        .unwrap();
    }

    fn edit_reference(&self, name: &str, from: &str, to: &str) {
        let path = self.references().join(format!("{name}.yaml"));
        let before = std::fs::read_to_string(&path).unwrap();
        let after = before.replace(from, to);
        assert_ne!(before, after, "reference edit had no effect");
        std::fs::write(path, after).unwrap();
    }

    fn ri(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        Command::cargo_bin("ri")
            .unwrap()
            .env("HOME", &self.home)
            .args(args)
            .assert()
    }

    fn install(&self, name: &str, version: &str) {
        self.ri(&["install", name, "-v", version, "-o", "linux", "-a", "amd64"])
            .success();
    }
}

fn host_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    }
}

fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        "arm" => "armv7",
        other => other,
    }
}

async fn serve(server: &httpmock::MockServer, path: &str, body: impl Into<Vec<u8>>) {
    let body = body.into();
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET).path(path);
            then.status(200).body(body);
        })
        .await;
}

async fn serve_definitions(server: &httpmock::MockServer, entries: &[(&str, &[u8])]) {
    serve(
        server,
        "/releases/download/latest/ri-releases-definitions.tar.gz",
        definitions_archive(entries),
    )
    .await;
}

async fn serve_linux_binaries(server: &httpmock::MockServer, name: &str, versions: &[&str]) {
    for version in versions {
        serve(
            server,
            &format!("/{name}_{version}_linux_amd64"),
            format!("{name}-{version}"),
        )
        .await;
    }
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// Definitions

#[tokio::test(flavor = "multi_thread")]
async fn init_accepts_published_definitions_and_identifies_them_by_filename() {
    let server = httpmock::MockServer::start_async().await;
    let archive: Vec<_> = PUBLISHED
        .iter()
        .map(|(name, contents)| (*name, contents.as_bytes()))
        .collect();
    serve_definitions(&server, &archive).await;
    let fixture = Fixture::new(&server.base_url());

    fixture.ri(&["init"]).success();

    fixture
        .ri(&["list", "--noformat"])
        .success()
        .stdout("age-keygen\nhelm\nhugo\npulumi\npulumi-language-go\npulumi-watch\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn update_definitions_command_accepts_published_definitions() {
    let server = httpmock::MockServer::start_async().await;
    let archive: Vec<_> = PUBLISHED
        .iter()
        .map(|(name, contents)| (*name, contents.as_bytes()))
        .collect();
    serve_definitions(&server, &archive).await;
    let fixture = Fixture::new(&server.base_url());

    fixture
        .ri(&["update-definitions"])
        .success()
        .stdout(contains("Updating reference definitions"))
        .stdout(contains("No need to update").not());

    assert_eq!(entries(&fixture.references()).len(), PUBLISHED.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn init_keeps_user_definitions_and_replaces_published_ones() {
    let server = httpmock::MockServer::start_async().await;
    let published = reference_yaml("hugo", "new-owner", "hugo", "https://example.test/new");
    serve_definitions(&server, &[("hugo.yaml", published.as_bytes())]).await;
    let fixture = Fixture::new(&server.base_url());
    fixture.write_reference("hugo", "https://example.test/old");
    fixture.write_reference("mine", "https://example.test/mine");
    let mine = std::fs::read(fixture.references().join("mine.yaml")).unwrap();

    fixture.ri(&["init"]).success();

    assert_eq!(
        std::fs::read(fixture.references().join("mine.yaml")).unwrap(),
        mine
    );
    assert_eq!(
        std::fs::read_to_string(fixture.references().join("hugo.yaml")).unwrap(),
        published
    );
}

#[test]
fn json_migration_rejects_a_document_that_is_not_a_usable_definition() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("in.json");
    let output = temp.path().join("out.yaml");
    std::fs::write(
        &input,
        br#"{"apiVersion":"reference/v1","kind":"Reference"}"#,
    )
    .unwrap();

    assert!(ri::definitions::migrate_json_to_yaml(&input, &output).is_err());
    assert!(!output.exists());
}

// State written by the Go version

#[test]
fn go_manifests_without_a_default_field_can_be_listed_and_cleaned() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "https://example.test");
    std::fs::create_dir_all(fixture.installed("hugo")).unwrap();
    std::fs::create_dir_all(fixture.bin()).unwrap();
    let manifest = include_str!("fixtures/go-manifest.yaml")
        .replace("/home/user/bin", &fixture.bin().to_string_lossy());
    std::fs::write(fixture.installed("hugo").join("v1.0.0.yaml"), manifest).unwrap();
    std::fs::write(fixture.bin().join("hugo_v1.0.0"), b"go binary").unwrap();

    fixture
        .ri(&["list", "hugo", "-i", "--noformat"])
        .success()
        .stdout("v1.0.0\n");
    fixture.ri(&["clean", "hugo", "-v", "v1.0.0"]).success();

    assert!(!fixture.bin().join("hugo_v1.0.0").exists());
}

// Install

#[tokio::test(flavor = "multi_thread")]
async fn install_defaults_to_the_host_platform() {
    let server = httpmock::MockServer::start_async().await;
    serve(
        &server,
        &format!("/hugo_v1_{}_{}", host_os(), host_arch()),
        "host binary",
    )
    .await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());

    fixture.ri(&["install", "hugo", "-v", "v1"]).success();

    assert_eq!(
        std::fs::read(fixture.bin().join("hugo")).unwrap(),
        b"host binary"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_install_uses_the_exact_binary_path() {
    let server = httpmock::MockServer::start_async().await;
    serve(
        &server,
        "/hugo_v1_linux_amd64",
        definitions_archive(&[
            ("bin/hugo", b"real binary".as_slice()),
            ("completions/hugo", b"completion".as_slice()),
        ]),
    )
    .await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.edit_reference("hugo", "mode: file", "mode: archive");
    fixture.edit_reference("hugo", "binaryPath: \".\"", "binaryPath: bin");

    fixture.install("hugo", "v1");

    assert_eq!(
        std::fs::read(fixture.bin().join("hugo")).unwrap(),
        b"real binary"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn archive_install_fails_when_the_binary_is_elsewhere() {
    let server = httpmock::MockServer::start_async().await;
    serve(
        &server,
        "/hugo_v1_linux_amd64",
        definitions_archive(&[("completions/hugo", b"completion".as_slice())]),
    )
    .await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.edit_reference("hugo", "mode: file", "mode: archive");
    fixture.edit_reference("hugo", "binaryPath: \".\"", "binaryPath: bin");

    fixture
        .ri(&["install", "hugo", "-v", "v1", "-o", "linux", "-a", "amd64"])
        .failure()
        .stderr(contains("bin/hugo"));

    assert!(!fixture.bin().join("hugo").exists());
}

#[test]
fn unsupported_platforms_are_rejected_before_any_download() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "http://127.0.0.1:9");
    fixture.edit_reference("hugo", "darwin: darwin", "darwin: \"\"");
    fixture.edit_reference("hugo", "      arm64: arm64\n", "");

    fixture
        .ri(&["install", "hugo", "-v", "v1", "-o", "darwin", "-a", "amd64"])
        .failure()
        .stderr(contains("not available for os darwin"));
    fixture
        .ri(&["install", "hugo", "-v", "v1", "-o", "linux", "-a", "arm64"])
        .failure()
        .stderr(contains("not available for arch arm64"));

    assert!(!fixture.bin().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_symlinked_install_directory_is_accepted() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    let real = fixture.home.join("dotfiles-bin");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, fixture.bin()).unwrap();

    fixture.install("hugo", "v1");
    assert_eq!(std::fs::read(real.join("hugo")).unwrap(), b"hugo-v1");

    fixture.ri(&["clean", "hugo", "--purge"]).success();
    assert!(entries(&real).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn binary_dir_from_the_configuration_is_the_default_install_path() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.write_config("binary:\n  dir: ~/tools\n");

    fixture.install("hugo", "v1");

    assert!(fixture.home.join("tools/hugo").exists());
    assert!(!fixture.bin().exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_containing_a_slash_can_be_listed_and_cleaned() {
    let server = httpmock::MockServer::start_async().await;
    serve(
        &server,
        "/hugo_kustomize/v5.0.0_linux_amd64",
        "nested version",
    )
    .await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());

    fixture.install("hugo", "kustomize/v5.0.0");
    fixture
        .ri(&["list", "hugo", "-i", "--noformat"])
        .success()
        .stdout("kustomize/v5.0.0\n");
    fixture.ri(&["clean", "hugo", "--purge"]).success();
    fixture
        .ri(&["list", "hugo", "-i", "--noformat"])
        .success()
        .stdout("");
}

#[test]
fn release_names_must_be_a_single_plain_component() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "https://example.test");

    for name in ["./hugo", "a/hugo"] {
        fixture
            .ri(&["install", name, "-v", "v1"])
            .failure()
            .stderr(contains("unsafe"));
    }
    fixture
        .ri(&["install", "hugo", "-v", "./v1"])
        .failure()
        .stderr(contains("unsafe"));
}

#[tokio::test(flavor = "multi_thread")]
async fn disabled_checksum_verification_is_reported() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());

    fixture
        .ri(&["install", "hugo", "-v", "v1", "-o", "linux", "-a", "amd64"])
        .success()
        .stdout(contains("Checksum verification disabled"));
}

// Clean

#[tokio::test(flavor = "multi_thread")]
async fn clean_skips_the_default_version_and_removes_the_others() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1", "v2"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.install("hugo", "v1");
    fixture.install("hugo", "v2");

    fixture
        .ri(&["clean", "hugo"])
        .success()
        .stdout(contains("Not deleted as default version"));

    assert_eq!(entries(&fixture.installed("hugo")), ["default", "v1.yaml"]);
    assert_eq!(entries(&fixture.bin()), ["hugo", "hugo_v1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn purge_succeeds_when_the_default_link_is_already_gone() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.install("hugo", "v1");
    std::fs::remove_file(fixture.bin().join("hugo")).unwrap();

    fixture.ri(&["clean", "hugo", "--purge"]).success();

    assert!(entries(&fixture.installed("hugo")).is_empty());
    assert!(entries(&fixture.bin()).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn purge_refuses_a_link_the_user_pointed_elsewhere() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.install("hugo", "v1");
    let own = fixture.home.join("own-hugo");
    std::fs::write(&own, b"own").unwrap();
    std::fs::remove_file(fixture.bin().join("hugo")).unwrap();
    std::os::unix::fs::symlink(&own, fixture.bin().join("hugo")).unwrap();

    fixture
        .ri(&["clean", "hugo", "--purge"])
        .failure()
        .stderr(contains("unmanaged"));

    assert_eq!(std::fs::read_link(fixture.bin().join("hugo")).unwrap(), own);
    assert!(fixture.bin().join("hugo_v1").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn clean_refuses_a_manifest_that_describes_another_version() {
    let server = httpmock::MockServer::start_async().await;
    serve_linux_binaries(&server, "hugo", &["v1", "v2"]).await;
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &server.base_url());
    fixture.install("hugo", "v1");
    fixture.install("hugo", "v2");
    let dir = fixture.installed("hugo");
    std::fs::copy(dir.join("v1.yaml"), dir.join("v2.yaml")).unwrap();

    fixture
        .ri(&["clean", "hugo", "-v", "v2"])
        .failure()
        .stderr(contains("version does not match"));

    assert!(fixture.bin().join("hugo_v1").exists());
    assert!(fixture.bin().join("hugo_v2").exists());
}

// Configuration

#[tokio::test(flavor = "multi_thread")]
async fn overlapping_state_directories_are_rejected_without_losing_state() {
    let server = httpmock::MockServer::start_async().await;
    let hugo = reference_yaml("hugo", "owner", "hugo", "https://example.test");
    serve_definitions(&server, &[("hugo.yaml", hugo.as_bytes())]).await;
    let fixture = Fixture::new(&server.base_url());
    let manifest = fixture.installed("hugo").join("v1.yaml");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(&manifest, b"installed").unwrap();
    let root = fixture.state().to_string_lossy().into_owned();

    for (references, releases) in [
        ("releases", "releases"),
        ("./releases/.", "releases"),
        ("releases/hugo", "releases"),
        ("all", "all/releases"),
        (root.as_str(), "releases"),
        ("references", "."),
    ] {
        fixture.write_config(&format!(
            "references:\n  dir: {references}\n  repo: {}\nreleases:\n  dir: {releases}\n",
            server.base_url()
        ));
        fixture
            .ri(&["init"])
            .failure()
            .stderr(contains("state directories"));
        assert_eq!(
            std::fs::read(&manifest).unwrap(),
            b"installed",
            "lost state with references {references} and releases {releases}"
        );
    }
}

#[test]
fn reading_the_configuration_does_not_rewrite_it() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    let contents = "# my comment\nrepo: https://example.test/custom\nfuture: value\n";
    fixture.write_config(contents);

    fixture.ri(&["list"]).success();

    assert_eq!(
        std::fs::read_to_string(fixture.config_file()).unwrap(),
        contents
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn init_creates_a_missing_configuration_file() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    std::fs::remove_dir_all(fixture.state()).unwrap();

    // The proxy setting keeps this test off the network, so the download itself fails.
    Command::cargo_bin("ri")
        .unwrap()
        .env("HOME", &fixture.home)
        .env("HTTPS_PROXY", "http://127.0.0.1:9")
        .arg("init")
        .assert()
        .failure();

    let written = std::fs::read_to_string(fixture.config_file()).unwrap();
    assert!(written.contains("dir: references"), "{written}");
}

// Interruption

#[test]
fn a_terminated_install_leaves_no_staging_files() {
    // Accepts the connection and never answers.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", &format!("http://{}", server.local_addr().unwrap()));
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_ri"))
        .env("HOME", &fixture.home)
        .args(["install", "hugo", "-v", "v1", "-o", "linux", "-a", "amd64"])
        .stderr(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let _connection = server.accept().unwrap();
    assert!(!entries(&fixture.bin()).is_empty(), "staging should exist");

    let killed = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());

    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(entries(&fixture.bin()).is_empty());
}

// Diagnostics

#[test]
fn unknown_releases_and_versions_are_named_in_errors() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "https://example.test");

    fixture
        .ri(&["install", "nosuch", "-v", "v1"])
        .failure()
        .stderr(contains("unknown release \"nosuch\"").and(contains("ri init")));
    fixture
        .ri(&["clean", "hugo", "-v", "v9"])
        .failure()
        .stderr(contains("version \"v9\" of \"hugo\" is not installed"));
}

#[test]
fn invalid_files_are_named_in_errors() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    std::fs::write(fixture.references().join("bad.yaml"), "metadata: {}\n").unwrap();
    fixture
        .ri(&["list"])
        .failure()
        .stderr(contains("bad.yaml").and(contains("missing field")));

    fixture.write_config("repo: [broken]\n");
    fixture
        .ri(&["list"])
        .failure()
        .stderr(contains("release-installer.yaml"));
}

#[test]
fn network_errors_include_the_url_and_the_cause() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "http://127.0.0.1:9");

    fixture
        .ri(&["install", "hugo", "-v", "v1", "-o", "linux", "-a", "amd64"])
        .failure()
        .stderr(contains("http://127.0.0.1:9/hugo_v1_linux_amd64").and(contains("refused")));
}

#[test]
fn debug_writes_diagnostics_to_stderr_only() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "https://example.test");

    fixture
        .ri(&["--debug", "list", "--noformat"])
        .success()
        .stdout("hugo\n")
        .stderr(contains("release-installer.yaml"));
    fixture.ri(&["list", "--noformat"]).success().stderr("");
}

#[test]
fn list_without_definitions_suggests_init() {
    let fixture = Fixture::new("http://127.0.0.1:9");
    std::fs::remove_dir(fixture.references()).unwrap();

    fixture.ri(&["list"]).success().stdout(contains("ri init"));
}

#[test]
fn help_describes_commands_and_options() {
    let fixture = Fixture::new("http://127.0.0.1:9");

    fixture
        .ri(&["--help"])
        .success()
        .stdout(contains("Download the published release definitions"))
        .stdout(contains("remove"));
    fixture
        .ri(&["install", "--help"])
        .success()
        .stdout(contains("Target operating system"));
}
