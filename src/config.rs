use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Serialize)]
pub struct Config {
    pub homedir: PathBuf,
    pub references: ReferenceConfig,
    pub releases: ReleaseConfig,
    pub binary: BinaryConfig,
    pub repo: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReferenceConfig {
    pub dir: PathBuf,
    pub repo: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseConfig {
    pub dir: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct BinaryConfig {
    pub dir: PathBuf,
}

#[derive(Debug, Default, Deserialize, Clone)]
struct ConfigFile {
    homedir: Option<PathBuf>,
    references: Option<ReferenceConfigFile>,
    releases: Option<ReleaseConfigFile>,
    binary: Option<BinaryConfigFile>,
    repo: Option<String>,
}

#[derive(Debug, Default, Deserialize, Clone)]
struct ReferenceConfigFile {
    dir: Option<PathBuf>,
    repo: Option<String>,
}

#[derive(Debug, Default, Deserialize, Clone)]
struct ReleaseConfigFile {
    dir: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize, Clone)]
struct BinaryConfigFile {
    dir: Option<PathBuf>,
}

impl Config {
    pub fn state_dir(home: &Path) -> PathBuf {
        home.join(".release-installer")
    }

    pub fn defaults(home: &Path) -> Self {
        let state = Self::state_dir(home);
        Self {
            homedir: state.clone(),
            references: ReferenceConfig {
                dir: state.join("references"),
                repo: "https://github.com/golgoth31/release-installer-definitions".to_owned(),
            },
            releases: ReleaseConfig {
                dir: state.join("releases"),
            },
            binary: BinaryConfig {
                dir: PathBuf::from("~/bin"),
            },
            repo: "https://github.com/golgoth31/release-installer".to_owned(),
        }
    }

    fn document_defaults(home: &Path) -> Self {
        let mut document = Self::defaults(home);
        document.references.dir = PathBuf::from("references");
        document.releases.dir = PathBuf::from("releases");
        document
    }

    fn apply_file(&mut self, file: &ConfigFile) -> Result<()> {
        if let Some(homedir) = &file.homedir
            && homedir != &self.homedir
        {
            return Err(Error::InvalidInput(format!(
                "homedir is fixed to the runtime state root {}; file value {} is not allowed",
                self.homedir.display(),
                homedir.display()
            )));
        }
        if let Some(repo) = &file.repo {
            self.repo = repo.clone();
        }
        if let Some(references) = &file.references {
            if let Some(dir) = &references.dir {
                self.references.dir = self.resolve_state_directory(dir)?;
            }
            if let Some(repo) = &references.repo {
                self.references.repo = repo.clone();
            }
        }
        if let Some(releases) = &file.releases
            && let Some(dir) = &releases.dir
        {
            self.releases.dir = self.resolve_state_directory(dir)?;
        }
        if let Some(binary) = &file.binary
            && let Some(dir) = &binary.dir
        {
            self.binary.dir = dir.clone();
        }
        self.reject_overlapping_state()
    }

    /// `init` and `update` replace the references directory as a whole, so it must not contain
    /// the configuration file or the installed releases.
    fn reject_overlapping_state(&self) -> Result<()> {
        let root = comparable(&self.homedir);
        let references = comparable(&self.references.dir);
        let releases = comparable(&self.releases.dir);
        if references == root
            || releases == root
            || references.starts_with(&releases)
            || releases.starts_with(&references)
        {
            return Err(Error::InvalidInput(format!(
                "state directories must be separate subdirectories of {}: references.dir is {}, releases.dir is {}",
                self.homedir.display(),
                self.references.dir.display(),
                self.releases.dir.display()
            )));
        }
        Ok(())
    }

    fn resolve_state_directory(&self, dir: &Path) -> Result<PathBuf> {
        if dir.as_os_str().is_empty() {
            return Err(Error::InvalidInput(
                "state directory must not be empty".to_owned(),
            ));
        }
        let state = &self.homedir;
        let candidate = if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            state.join(dir)
        };
        let relative = candidate.strip_prefix(state).map_err(|_| {
            Error::InvalidInput(format!(
                "state directory {} escapes the fixed state root {}",
                candidate.display(),
                state.display()
            ))
        })?;
        crate::fsutil::ensure_within(state, relative).map_err(|error| {
            Error::InvalidInput(format!(
                "invalid state directory {}: {error}",
                dir.display()
            ))
        })?;
        ensure_existing_ancestors_within(state, &candidate)?;
        Ok(candidate)
    }

    fn write_document(&self, destination: &Path) -> Result<()> {
        let yaml = crate::go_yaml::to_string(self, crate::go_yaml::Style::V3)?;
        crate::fsutil::atomic_write(destination, yaml.as_bytes(), 0o644)
    }

    pub fn default_file(home: &Path) -> PathBuf {
        Self::state_dir(home).join("release-installer.yaml")
    }

    pub fn load(path: Option<&Path>, home: &Path) -> Result<Self> {
        let selected = path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| Self::default_file(home));
        log::debug!("configuration file: {}", selected.display());
        let bytes = match std::fs::read(&selected) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && path.is_some() => {
                return Err(Error::InvalidInput(format!(
                    "configuration file not found: {}",
                    selected.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::defaults(home));
            }
            Err(error) => return Err(Error::Io(error).at(&selected)),
        };
        let file: ConfigFile =
            serde_yaml::from_slice(&bytes).map_err(|error| Error::Yaml(error).at(&selected))?;
        let mut config = Self::defaults(home);
        config.apply_file(&file)?;

        Ok(config)
    }

    pub fn write_default(path: &Path, home: &Path) -> Result<()> {
        Self::document_defaults(home).write_document(path)
    }
}

/// Resolves symlinks and case differences in the part of the path that exists.
fn comparable(path: &Path) -> PathBuf {
    let normalized: PathBuf = path.components().collect();
    for ancestor in normalized.ancestors() {
        if let Ok(canonical) = ancestor.canonicalize()
            && let Ok(rest) = normalized.strip_prefix(ancestor)
        {
            return canonical.join(rest).components().collect();
        }
    }
    normalized
}

fn ensure_existing_ancestors_within(base: &Path, candidate: &Path) -> Result<()> {
    let canonical_base = nearest_existing_ancestor(base)?;
    let canonical_candidate = nearest_existing_ancestor(candidate)?;
    if !canonical_candidate.starts_with(&canonical_base) {
        return Err(Error::InvalidInput(format!(
            "state directory {} escapes the fixed state root {} through a symlink",
            candidate.display(),
            base.display()
        )));
    }
    Ok(())
}

fn nearest_existing_ancestor(path: &Path) -> Result<PathBuf> {
    let mut current = path;
    loop {
        match std::fs::symlink_metadata(current) {
            Ok(_) => return Ok(current.canonicalize()?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                current = current.parent().ok_or_else(|| {
                    Error::InvalidInput(format!(
                        "state directory has no existing ancestor: {}",
                        path.display()
                    ))
                })?;
            }
            Err(error) => return Err(Error::Io(error)),
        }
    }
}
