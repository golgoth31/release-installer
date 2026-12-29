// Each test binary uses a different part of this module.
#![allow(dead_code)]

pub mod archives;

use std::path::PathBuf;

use assert_cmd::Command;
use flate2::Compression;
use flate2::write::GzEncoder;
use ri::config::Config;

/// The `ri` binary, without the caller's color settings, which would change the expected output.
pub fn ri() -> Command {
    let mut command = Command::cargo_bin("ri").expect("failed to locate ri binary");
    for name in ["NO_COLOR", "CLICOLOR", "CLICOLOR_FORCE", "FORCE_COLOR"] {
        command.env_remove(name);
    }
    command
}

pub struct CliFixture {
    _temp: tempfile::TempDir,
    pub home: PathBuf,
    pub config_path: PathBuf,
    pub references_dir: PathBuf,
    pub releases_dir: PathBuf,
}

impl CliFixture {
    pub fn new(references_repo: &str) -> Self {
        let temp = tempfile::tempdir().expect("failed to create CLI fixture");
        let home = temp.path().join("home");
        let state = Config::state_dir(&home);
        let references_dir = state.join("references");
        let releases_dir = state.join("releases");
        let config_path = temp.path().join("config.yaml");
        std::fs::create_dir_all(&home).expect("failed to create fixture home");

        let config = format!(
            "homedir: {}\nreferences:\n  dir: {}\n  repo: {}\nreleases:\n  dir: {}\nbinary:\n  dir: {}\nrepo: {}\n",
            yaml_string(&state.to_string_lossy()),
            yaml_string(&references_dir.to_string_lossy()),
            yaml_string(references_repo),
            yaml_string(&releases_dir.to_string_lossy()),
            yaml_string(&temp.path().join("bin").to_string_lossy()),
            yaml_string("https://github.com/golgoth31/release-installer"),
        );
        std::fs::write(&config_path, config).expect("failed to write fixture config");

        Self {
            _temp: temp,
            home,
            config_path,
            references_dir,
            releases_dir,
        }
    }

    pub fn command(&self) -> Command {
        let mut command = ri();
        command
            .env("HOME", &self.home)
            .arg("--config")
            .arg(&self.config_path);
        command
    }

    pub fn write_reference(&self, name: &str, owner: &str, repo: &str, file_url: &str) {
        std::fs::create_dir_all(&self.references_dir).expect("failed to create references dir");
        std::fs::write(
            self.references_dir.join(format!("{name}.yaml")),
            reference_yaml(name, owner, repo, file_url),
        )
        .expect("failed to write reference");
    }

    pub fn write_installed(&self, name: &str, version: &str, default: bool) {
        let install_dir = self.releases_dir.join(name);
        std::fs::create_dir_all(&install_dir).expect("failed to create install dir");
        if default {
            std::fs::write(install_dir.join("default"), version)
                .expect("failed to write default version");
        }
        let manifest = format!(
            "apiVersion: release/v1\nkind: Release\nmetadata:\n  name: {}\n  web: \"\"\nspec:\n  version: {}\n  os: linux\n  arch: amd64\n  path: \"~/bin\"\n  binary: {}\n  default: {}\n",
            yaml_string(name),
            yaml_string(version),
            yaml_string(name),
            default,
        );
        std::fs::write(install_dir.join(format!("{version}.yaml")), manifest)
            .expect("failed to write installed release");
    }
}

pub fn reference_yaml(name: &str, owner: &str, repo: &str, file_url: &str) -> String {
    format!(
        "apiVersion: reference/v1\nkind: Reference\nmetadata:\n  name: {}\n  web: {}\nspec:\n  repo:\n    type: github\n    name: {}\n    owner: {}\n  file:\n    url: {}\n    src: {}\n    binary: {}\n    mode: file\n    binaryPath: \".\"\n    link: \"\"\n  checksum:\n    check: false\n    url: {}\n    file: \"\"\n    format: sha256\n  available:\n    os:\n      linux: linux\n      windows: windows\n      darwin: darwin\n    arch:\n      i386: \"386\"\n      amd64: amd64\n      arm64: arm64\n      arm: armv7\n",
        yaml_string(name),
        yaml_string(&format!("https://example.test/{name}")),
        yaml_string(repo),
        yaml_string(owner),
        yaml_string(file_url),
        yaml_string(&(format!("{name}_") + "{{ .Version }}_{{ .Os }}_{{ .Arch }}")),
        yaml_string(name),
        yaml_string(file_url),
    )
}

pub fn definitions_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, contents) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(contents.len() as u64);
        header.set_cksum();
        builder
            .append_data(&mut header, name, *contents)
            .expect("failed to append definitions fixture");
    }
    builder
        .into_inner()
        .expect("failed to finish tar builder")
        .finish()
        .expect("failed to finish gzip fixture")
}

fn yaml_string(value: &str) -> String {
    serde_json::to_string(value).expect("failed to quote YAML string")
}
