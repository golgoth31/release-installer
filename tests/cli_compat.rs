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
