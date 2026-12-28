use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::{
    InstalledRelease, InstalledReleaseSpec, Metadata, Reference, load_installed, load_reference,
    myself_reference, validate_safe_definition_name,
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
        validate_safe_definition_name(name)?;
        validate_version(version)?;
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
            if !reference_file.try_exists()? {
                return Err(Error::InvalidInput(format!(
                    "unknown release {name:?}: no definition at {}; run `ri init` to download definitions or `ri list` to see them",
                    reference_file.display()
                )));
            }
            load_reference(&reference_file)?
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
        let installed = release.load_manifest()?;
        Ok(Self {
            installed,
            ..release
        })
    }

    pub(crate) fn load_manifest(&self) -> Result<InstalledRelease> {
        if !self.paths.version_file.try_exists()? {
            return Err(Error::InvalidInput(format!(
                "version {:?} of {:?} is not installed",
                self.installed.spec.version, self.installed.metadata.name
            )));
        }
        load_installed(&self.paths.version_file)
    }

    pub fn default_version(&self) -> Result<Option<String>> {
        match std::fs::read_to_string(&self.paths.default_file) {
            Ok(version) => Ok(Some(version)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Versions are manifest paths relative to the release directory, because upstream tags
    /// such as `kustomize/v5.0.0` contain slashes.
    pub fn list_versions(&self) -> Result<Vec<String>> {
        let mut versions = Vec::new();
        if !self.paths.install_dir.is_dir() {
            return Ok(versions);
        }
        let entries = WalkDir::new(&self.paths.install_dir)
            .into_iter()
            .filter_entry(|entry| !is_transaction_directory(entry));
        for entry in entries {
            let entry = entry.map_err(|error| Error::InvalidInput(error.to_string()))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(&self.paths.install_dir) else {
                continue;
            };
            let name = relative.to_string_lossy();
            if let Some(version) = name.strip_suffix(".yaml") {
                versions.push(version.to_owned());
            }
        }
        versions.sort();
        Ok(versions)
    }
}

/// Backups survive a failed rollback; their contents are not installed versions.
fn is_transaction_directory(entry: &walkdir::DirEntry) -> bool {
    entry.file_type().is_dir() && entry.file_name().to_string_lossy().starts_with(".ri-")
}

/// Accepts an empty version, which callers use to inspect a release as a whole.
fn validate_version(version: &str) -> Result<()> {
    let safe = version.is_empty()
        || version
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\0'));
    if !safe {
        return Err(Error::InvalidInput(format!("unsafe version: {version:?}")));
    }
    Ok(())
}
