use std::collections::HashSet;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::{Error, Result};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub api_version: String,
    pub kind: String,
    pub metadata: Metadata,
    pub spec: ReferenceSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRelease {
    pub api_version: String,
    pub kind: String,
    pub metadata: Metadata,
    pub spec: InstalledReleaseSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub web: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repo {
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub owner: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSpec {
    pub url: String,
    pub src: String,
    pub binary: String,
    pub mode: String,
    pub binary_path: String,
    pub link: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Checksum {
    pub check: bool,
    pub url: String,
    pub file: String,
    pub format: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Available {
    pub os: OsMapping,
    pub arch: ArchMapping,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OsMapping {
    pub linux: String,
    pub windows: String,
    pub darwin: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchMapping {
    pub i386: String,
    pub amd64: String,
    pub arm64: String,
    pub arm: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSpec {
    pub repo: Repo,
    pub file: FileSpec,
    pub checksum: Checksum,
    pub available: Available,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledReleaseSpec {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub path: String,
    pub binary: String,
    pub default: bool,
}

impl Reference {
    pub fn validate(&self) -> Result<()> {
        match (self.kind.as_str(), self.api_version.as_str()) {
            ("Reference", "reference/v1") | ("Release", "release/v1") => {}
            _ => {
                return Err(Error::InvalidInput(format!(
                    "unsupported apiVersion {:?} for reference kind {:?}",
                    self.api_version, self.kind
                )));
            }
        }
        require_nonempty(&self.metadata.name, "metadata.name")?;
        require_nonempty(&self.spec.repo.kind, "spec.repo.type")?;
        require_nonempty(&self.spec.repo.name, "spec.repo.name")?;
        require_nonempty(&self.spec.repo.owner, "spec.repo.owner")?;
        require_nonempty(&self.spec.file.binary, "spec.file.binary")
    }
}

impl InstalledRelease {
    pub fn validate(&self) -> Result<()> {
        if self.kind != "Release"
            || !matches!(self.api_version.as_str(), "release/v1" | "install/v1")
        {
            return Err(Error::InvalidInput(format!(
                "unsupported apiVersion {:?} for installed release kind {:?}",
                self.api_version, self.kind
            )));
        }
        require_nonempty(&self.metadata.name, "metadata.name")?;
        require_nonempty(&self.spec.binary, "spec.binary")
    }
}

pub fn load_reference(path: &Path) -> Result<Reference> {
    let bytes = std::fs::read(path)?;
    let reference: Reference = serde_yaml::from_slice(&bytes)?;
    reference.validate()?;
    Ok(reference)
}

pub fn load_definition(path: &Path) -> Result<Reference> {
    let reference = load_reference(path)?;
    validate_definition_filename(path, &reference)?;
    Ok(reference)
}

pub fn validate_definition_activation(
    path: &Path,
    reference: &Reference,
    logical_names: &mut HashSet<String>,
) -> Result<()> {
    validate_definition_filename(path, reference)?;
    if !logical_names.insert(reference.metadata.name.clone()) {
        return Err(Error::InvalidInput(format!(
            "duplicate logical definition name: {}",
            reference.metadata.name
        )));
    }
    Ok(())
}

fn validate_definition_filename(path: &Path, reference: &Reference) -> Result<()> {
    if path.extension().and_then(|extension| extension.to_str()) != Some("yaml") {
        return Err(Error::InvalidInput(format!(
            "definition filename must have a .yaml extension: {}",
            path.display()
        )));
    }
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| Error::InvalidInput("definition filename stem is not UTF-8".to_owned()))?;
    validate_safe_definition_name(stem)?;
    validate_safe_definition_name(&reference.metadata.name)?;
    if stem != reference.metadata.name {
        return Err(Error::InvalidInput(format!(
            "definition filename/metadata mismatch for {}: filename stem {stem:?} does not match metadata.name {:?}",
            path.display(),
            reference.metadata.name
        )));
    }
    Ok(())
}

fn validate_safe_definition_name(name: &str) -> Result<()> {
    let mut components = Path::new(name).components();
    let safe = !name.is_empty()
        && name != "."
        && name != ".."
        && !name
            .chars()
            .any(|character| matches!(character, '/' | '\\' | '\0'))
        && matches!(components.next(), Some(Component::Normal(_)))
        && components.next().is_none();
    if !safe {
        return Err(Error::InvalidInput(format!(
            "unsafe definition name: {name:?}"
        )));
    }
    Ok(())
}

pub fn load_installed(path: &Path) -> Result<InstalledRelease> {
    let bytes = std::fs::read(path)?;
    let installed: InstalledRelease = serde_yaml::from_slice(&bytes)?;
    installed.validate()?;
    Ok(installed)
}

pub fn myself_reference(config: &Config) -> Reference {
    Reference {
        api_version: "release/v1".to_owned(),
        kind: "Release".to_owned(),
        metadata: Metadata {
            name: "release-installer".to_owned(),
            web: config.repo.clone(),
        },
        spec: ReferenceSpec {
            repo: Repo {
                kind: "github".to_owned(),
                name: "release-installer".to_owned(),
                owner: "golgoth31".to_owned(),
            },
            file: FileSpec {
                url: format!("{}/releases/download/{{{{ .Version }}}}", config.repo),
                src: "ri_{{ .Version }}_{{ .Os }}_{{ .Arch }}".to_owned(),
                binary: "ri".to_owned(),
                mode: "file".to_owned(),
                binary_path: ".".to_owned(),
                link: String::new(),
            },
            checksum: Checksum {
                check: true,
                url: format!("{}/releases/download/{{{{ .Version }}}}", config.repo),
                file: "ri_{{ .Version }}_SHA256SUMS.txt".to_owned(),
                format: "sha256".to_owned(),
            },
            available: Available {
                os: OsMapping {
                    linux: "linux".to_owned(),
                    windows: "windows".to_owned(),
                    darwin: "darwin".to_owned(),
                },
                arch: ArchMapping {
                    i386: "386".to_owned(),
                    amd64: "amd64".to_owned(),
                    arm64: "arm64".to_owned(),
                    arm: "armv7".to_owned(),
                },
            },
        },
    }
}

pub fn migrate_json_to_yaml(input: &Path, output: &Path) -> Result<()> {
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(input)?)?;
    let yaml = crate::go_yaml::to_string(&value, crate::go_yaml::Style::V2)?;
    crate::fsutil::atomic_write(output, yaml.as_bytes(), 0o644)
}

fn require_nonempty(value: &str, field: &str) -> Result<()> {
    if value.trim().is_empty() {
        Err(Error::InvalidInput(format!("{field} must not be empty")))
    } else {
        Ok(())
    }
}
