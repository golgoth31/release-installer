use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::{
    InstalledRelease, InstalledReleaseSpec, Metadata, Reference, load_definition, load_installed,
    myself_reference,
};
use crate::fsutil::ensure_within;
use crate::{Error, Result};

fn effective_link_relative(binary_name: &str, link: &str) -> Result<PathBuf> {
    let relative = if link.is_empty() {
        PathBuf::from(binary_name)
    } else {
        PathBuf::from(link)
    };
    ensure_within(Path::new("/"), &relative)?;
    Ok(relative)
}

pub(crate) fn versioned_binary_path(
    install_dir: &Path,
    binary_name: &str,
    link: &str,
    version: &str,
) -> Result<PathBuf> {
    let mut relative = effective_link_relative(binary_name, link)?.into_os_string();
    relative.push(format!("_{version}"));
    let relative = PathBuf::from(relative);
    ensure_within(install_dir, &relative)?;
    Ok(install_dir.join(relative))
}

pub(crate) fn default_link_path(base: &Path, binary_name: &str, link: &str) -> Result<PathBuf> {
    let relative = effective_link_relative(binary_name, link)?;
    ensure_within(base, &relative)?;
    Ok(base.join(relative))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePaths {
    pub install_dir: PathBuf,
    pub version_file: PathBuf,
    pub default_file: PathBuf,
}

#[derive(Debug, Clone)]
pub struct Release {
    pub reference: Reference,
    pub installed: InstalledRelease,
    pub paths: ReleasePaths,
    pub(crate) config: Config,
}

impl Release {
    pub fn new(config: &Config, name: &str, version: &str) -> Result<Self> {
        ensure_within(&config.releases.dir, Path::new(name))?;
        let install_dir = config.releases.dir.join(name);
        ensure_within(&install_dir, Path::new(&format!("{version}.yaml")))?;
        let version_file = install_dir.join(format!("{version}.yaml"));
        ensure_within(&install_dir, Path::new("default"))?;
        let default_file = install_dir.join("default");
        let reference = if name == "myself" {
            myself_reference(config)
        } else {
            ensure_within(&config.references.dir, Path::new(&format!("{name}.yaml")))?;
            let reference_file = config.references.dir.join(format!("{name}.yaml"));
            load_definition(&reference_file)?
        };
        let installed = InstalledRelease {
            api_version: "release/v1".to_owned(),
            kind: "Release".to_owned(),
            metadata: Metadata {
                name: name.to_owned(),
                web: String::new(),
            },
            spec: InstalledReleaseSpec {
                version: version.to_owned(),
                os: String::new(),
                arch: String::new(),
                path: String::new(),
                binary: reference.spec.file.binary.clone(),
                default: false,
            },
        };

        Ok(Self {
            reference,
            installed,
            config: config.clone(),
            paths: ReleasePaths {
                install_dir,
                version_file,
                default_file,
            },
        })
    }

    pub fn load(config: &Config, name: &str, version: &str) -> Result<Self> {
        let release = Self::new(config, name, version)?;
        let installed = load_installed(&release.paths.version_file)?;
        Ok(Self {
            installed,
            ..release
        })
    }

    pub fn default_version(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(&self.paths.default_file) {
            Ok(version) => Ok(Some(version)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    pub fn list_versions(&self) -> Result<Vec<String>> {
        let mut versions = Vec::new();
        if !self.paths.install_dir.is_dir() {
            return Ok(versions);
        }
        for entry in WalkDir::new(&self.paths.install_dir) {
            let entry = entry.map_err(|error| Error::InvalidInput(error.to_string()))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if name == "default" {
                continue;
            }
            if let Some(version) = name.strip_suffix(".yaml") {
                versions.push(version.to_owned());
            }
        }
        versions.sort();
        versions.dedup();
        Ok(versions)
    }
}
