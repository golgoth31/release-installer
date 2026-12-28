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

#[derive(Debug, Default, Deserialize)]
struct ConfigFile {
    homedir: Option<PathBuf>,
    references: Option<ReferenceConfigFile>,
    releases: Option<ReleaseConfigFile>,
    binary: Option<BinaryConfigFile>,
    repo: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ReferenceConfigFile {
    dir: Option<PathBuf>,
    repo: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ReleaseConfigFile {
    dir: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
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

    pub fn load(path: Option<&Path>, home: &Path) -> Result<Self> {
        let selected = path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| Self::state_dir(home).join("release-installer.yaml"));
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
            Err(error) => return Err(Error::Io(error)),
        };
        let file: ConfigFile = serde_yaml::from_slice(&bytes)?;
        let mut config = Self::defaults(home);

        if let Some(homedir) = file.homedir {
            config.homedir = homedir;
        }
        if let Some(repo) = file.repo {
            config.repo = repo;
        }
        if let Some(references) = file.references {
            if let Some(dir) = references.dir {
                config.references.dir = resolve_from(&config.homedir, dir);
            }
            if let Some(repo) = references.repo {
                config.references.repo = repo;
            }
        }
        if let Some(releases) = file.releases
            && let Some(dir) = releases.dir
        {
            config.releases.dir = resolve_from(&config.homedir, dir);
        }
        if let Some(binary) = file.binary
            && let Some(dir) = binary.dir
        {
            config.binary.dir = dir;
        }

        Ok(config)
    }

    pub fn write_default(path: &Path, home: &Path) -> Result<()> {
        let parent = path.parent().ok_or_else(|| {
            Error::InvalidInput("configuration destination has no parent".to_owned())
        })?;
        let destination = parent.join("release-installer.yaml");
        let yaml = serde_yaml::to_string(&Self::defaults(home))?;
        crate::fsutil::atomic_write(&destination, yaml.as_bytes(), 0o600)
    }
}

fn resolve_from(base: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}
