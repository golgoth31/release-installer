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
    let version = std::env::var("EXPECTED_RI_VERSION").unwrap_or_else(|_| "dev".to_owned());
    let date = std::env::var("EXPECTED_RI_BUILD_DATE").unwrap_or_else(|_| "unknown".to_owned());
    let built_by = std::env::var("EXPECTED_RI_BUILT_BY").unwrap_or_else(|_| "cargo".to_owned());
    let expected = format!("Version: {version}\nBuild date: {date}\nBuild by: {built_by}\n");

    let mut command = Command::cargo_bin("ri").unwrap();
    command.arg("version").assert().success().stdout(expected);
}
