use std::{path::Path, process::Command as ProcessCommand};

use assert_cmd::Command;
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
