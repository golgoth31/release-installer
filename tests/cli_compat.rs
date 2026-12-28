mod common;

use std::{path::Path, process::Command as ProcessCommand};

use assert_cmd::Command;
use common::{CliFixture, definitions_archive, reference_yaml};
use predicates::prelude::*;

#[test]
fn version_command_is_available() {
    let mut command = Command::cargo_bin("ri").unwrap();
    command
        .arg("version")
        .assert()
        .success()
        .stdout(predicate::str::contains("Version:"))
        .stdout(predicate::str::contains("Build date:"))
        .stdout(predicate::str::contains("Build by:"));
}

#[test]
fn version_command_reports_current_build_metadata() {
    let version = std::env::var("RI_VERSION").unwrap_or_else(|_| "dev".to_owned());
    let date = std::env::var("RI_BUILD_DATE").unwrap_or_else(|_| "unknown".to_owned());
    let built_by = std::env::var("RI_BUILT_BY").unwrap_or_else(|_| "cargo".to_owned());
    let expected = metadata_output(&version, &date, &built_by);

    let mut command = Command::cargo_bin("ri").unwrap();
    command.arg("version").assert().success().stdout(expected);
}

#[test]
fn version_command_metadata_refreshes_between_builds() {
    let temp = tempfile::tempdir().expect("failed to create temporary directory");
    let crate_dir = temp.path().join("crate");
    let src_dir = crate_dir.join("src");
    let target_dir = temp.path().join("target");
    let cargo_home = temp.path().join("cargo-home");
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));

    std::fs::create_dir_all(&src_dir).expect("failed to create temporary crate source directory");
    std::fs::copy(manifest_dir.join("build.rs"), crate_dir.join("build.rs"))
        .expect("failed to copy the production build script");
    std::fs::copy(
        manifest_dir.join("src/build_info.rs"),
        src_dir.join("build_info.rs"),
    )
    .expect("failed to copy the production build metadata");
    std::fs::write(
        crate_dir.join("Cargo.toml"),
        r#"[package]
name = "ri-metadata-rebuild-test"
version = "0.0.0"
edition = "2024"
build = "build.rs"

[[bin]]
name = "ri"
path = "src/main.rs"
"#,
    )
    .expect("failed to write the temporary crate manifest");
    std::fs::write(
        src_dir.join("main.rs"),
        r#"mod build_info;

fn main() {
    let build = build_info::BUILD;
    print!(
        "Version: {}\nBuild date: {}\nBuild by: {}\n",
        build.version, build.date, build.built_by
    );
}
"#,
    )
    .expect("failed to write the temporary crate binary");

    let first = build_and_run_metadata(
        &crate_dir,
        &target_dir,
        &cargo_home,
        "1.2.3",
        "2026-01-02T03:04:05Z",
        "first-builder",
    );
    assert_eq!(
        first,
        metadata_output("1.2.3", "2026-01-02T03:04:05Z", "first-builder"),
        "first build output mismatch"
    );

    let second = build_and_run_metadata(
        &crate_dir,
        &target_dir,
        &cargo_home,
        "9.8.7",
        "2026-12-28T12:00:00Z",
        "second-builder",
    );
    assert_eq!(
        second,
        metadata_output("9.8.7", "2026-12-28T12:00:00Z", "second-builder"),
        "second build retained stale metadata"
    );
}

fn metadata_output(version: &str, date: &str, built_by: &str) -> String {
    format!("Version: {version}\nBuild date: {date}\nBuild by: {built_by}\n")
}

fn build_and_run_metadata(
    crate_dir: &Path,
    target_dir: &Path,
    cargo_home: &Path,
    version: &str,
    date: &str,
    built_by: &str,
) -> String {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = ProcessCommand::new(cargo)
        .current_dir(crate_dir)
        .args(["build", "--offline", "--bin", "ri"])
        .env("CARGO_HOME", cargo_home)
        .env("CARGO_TARGET_DIR", target_dir)
        .env("RI_VERSION", version)
        .env("RI_BUILD_DATE", date)
        .env("RI_BUILT_BY", built_by)
        .output()
        .expect("failed to execute cargo build");
    assert!(
        output.status.success(),
        "cargo build failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let binary = target_dir
        .join("debug")
        .join(format!("ri{}", std::env::consts::EXE_SUFFIX));
    let output = ProcessCommand::new(binary)
        .output()
        .expect("failed to execute the metadata binary");
    assert!(
        output.status.success(),
        "metadata binary failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8(output.stdout).expect("metadata output was not UTF-8")
}

#[tokio::test]
async fn github_versions_at_reads_tags_and_honors_the_limit() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/repos/owner/repo/releases")
                .query_param("per_page", "2")
                .header("user-agent", "ri");
            then.status(200).json_body(serde_json::json!([
                { "tag_name": "v1.2.0" },
                { "tag_name": "v1.1.0" }
            ]));
        })
        .await;

    let versions = ri::network::github_versions_at(
        &reqwest::Client::new(),
        &server.base_url(),
        "owner",
        "repo",
        2,
    )
    .await
    .unwrap();

    assert_eq!(versions, ["v1.2.0", "v1.1.0"]);
    mock.assert_async().await;
}

#[tokio::test]
async fn empty_github_release_list_is_not_a_panic() {
    let server = httpmock::MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/repos/owner/repo/releases");
            then.status(200).json_body(serde_json::json!([]));
        })
        .await;

    let client = reqwest::Client::new();
    let versions = ri::network::github_versions_at(&client, &server.base_url(), "owner", "repo", 5)
        .await
        .unwrap();

    assert!(versions.is_empty());
}

#[tokio::test]
async fn download_streams_the_response_to_the_destination() {
    let server = httpmock::MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/definitions.tar.gz");
            then.status(200).body("downloaded contents");
        })
        .await;
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("nested/definitions.tar.gz");

    ri::network::download(
        &reqwest::Client::new(),
        &format!("{}/definitions.tar.gz", server.base_url()),
        &destination,
    )
    .await
    .unwrap();

    assert_eq!(
        std::fs::read(destination).unwrap(),
        b"downloaded contents".as_slice()
    );
}

#[tokio::test]
async fn download_http_errors_preserve_the_previous_file() {
    let server = httpmock::MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET).path("/missing");
            then.status(503).body("unavailable");
        })
        .await;
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("definitions.tar.gz");
    std::fs::write(&destination, b"previous contents").unwrap();

    let result = ri::network::download(
        &reqwest::Client::new(),
        &format!("{}/missing", server.base_url()),
        &destination,
    )
    .await;

    assert!(matches!(result, Err(ri::Error::Http(_))));
    assert_eq!(std::fs::read(destination).unwrap(), b"previous contents");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_release_noformat_prints_plain_github_versions() {
    let server = httpmock::MockServer::start_async().await;
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/repos/gohugoio/hugo/releases")
                .query_param("per_page", "2");
            then.status(200).json_body(serde_json::json!([
                { "tag_name": "v0.150.0" },
                { "tag_name": "v0.149.0" }
            ]));
        })
        .await;
    let fixture = CliFixture::new(&server.base_url());
    fixture.write_reference(
        "hugo",
        "gohugoio",
        "hugo",
        &format!("{}/releases/download/{{{{ .Version }}}}", server.base_url()),
    );

    fixture
        .command()
        .args(["list", "hugo", "--number", "2", "--noformat"])
        .assert()
        .success()
        .stdout("v0.150.0\nv0.149.0\n")
        .stderr("");
    mock.assert_async().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn list_release_noformat_accepts_an_empty_github_response() {
    let server = httpmock::MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/repos/owner/empty/releases");
            then.status(200).json_body(serde_json::json!([]));
        })
        .await;
    let fixture = CliFixture::new(&server.base_url());
    fixture.write_reference(
        "empty",
        "owner",
        "empty",
        &format!("{}/releases/download/{{{{ .Version }}}}", server.base_url()),
    );

    fixture
        .command()
        .args(["list", "empty", "--noformat"])
        .assert()
        .success()
        .stdout("")
        .stderr("");
}

#[test]
fn list_without_a_release_reads_local_yaml_definitions() {
    let fixture = CliFixture::new("http://127.0.0.1:9");
    fixture.write_reference(
        "terraform",
        "hashicorp",
        "terraform",
        "https://example.test/terraform",
    );
    fixture.write_reference("hugo", "gohugoio", "hugo", "https://example.test/hugo");
    std::fs::write(fixture.references_dir.join("ignored.txt"), b"not YAML").unwrap();

    fixture
        .command()
        .args(["list", "--noformat"])
        .assert()
        .success()
        .stdout("hugo\nterraform\n")
        .stderr("");
}

#[test]
fn list_installed_release_noformat_reads_local_versions() {
    let fixture = CliFixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "gohugoio", "hugo", "https://example.test/hugo");
    fixture.write_installed("hugo", "v0.149.0", false);
    fixture.write_installed("hugo", "v0.150.0", true);

    fixture
        .command()
        .args(["list", "hugo", "--installed", "--noformat"])
        .assert()
        .success()
        .stdout("v0.149.0\nv0.150.0\n")
        .stderr("");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn init_downloads_and_extracts_a_local_definitions_archive() {
    let server = httpmock::MockServer::start_async().await;
    let hugo = reference_yaml("hugo", "gohugoio", "hugo", "https://example.test/hugo");
    let archive = definitions_archive(&[
        ("nested/hugo.yaml", hugo.as_bytes()),
        ("README.md", b"definitions".as_slice()),
    ]);
    let mock = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/releases/download/latest/ri-releases-definitions.tar.gz");
            then.status(200).body(archive);
        })
        .await;
    let fixture = CliFixture::new(&server.base_url());

    fixture.command().arg("init").assert().success().stderr("");

    assert!(fixture.releases_dir.is_dir());
    let installed = fixture.references_dir.join("hugo.yaml");
    assert!(installed.is_file());
    assert_eq!(
        ri::definitions::load_reference(&installed)
            .unwrap()
            .metadata
            .name,
        "hugo"
    );
    assert!(!fixture.references_dir.join("README.md").exists());
    mock.assert_async().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn init_validation_failure_preserves_previous_definitions() {
    let server = httpmock::MockServer::start_async().await;
    let archive = definitions_archive(&[("broken.yaml", b"not: [valid".as_slice())]);
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET)
                .path("/releases/download/latest/ri-releases-definitions.tar.gz");
            then.status(200).body(archive);
        })
        .await;
    let fixture = CliFixture::new(&server.base_url());
    fixture.write_reference("hugo", "gohugoio", "hugo", "https://example.test/old");
    let previous_path = fixture.references_dir.join("hugo.yaml");
    let previous = std::fs::read(&previous_path).unwrap();

    fixture
        .command()
        .arg("init")
        .assert()
        .failure()
        .stdout("")
        .stderr(predicate::str::contains("broken.yaml"));

    assert_eq!(std::fs::read(previous_path).unwrap(), previous);
    assert!(!fixture.references_dir.join("broken.yaml").exists());
}

#[test]
fn version_accepts_global_flags_without_changing_its_output() {
    let fixture = CliFixture::new("http://127.0.0.1:9");
    let version = std::env::var("RI_VERSION").unwrap_or_else(|_| "dev".to_owned());
    let date = std::env::var("RI_BUILD_DATE").unwrap_or_else(|_| "unknown".to_owned());
    let built_by = std::env::var("RI_BUILT_BY").unwrap_or_else(|_| "cargo".to_owned());

    fixture
        .command()
        .args(["version", "--debug"])
        .assert()
        .success()
        .stdout(metadata_output(&version, &date, &built_by))
        .stderr("");
}
