use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Yaml(#[from] serde_yaml::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error("archive error: {0}")]
    Archive(String),
    #[error("checksum verification failed: {0}")]
    Checksum(String),
    /// The operation failed and undoing it failed too; the message names the preserved backups.
    #[error("{0}")]
    Rollback(String),
    #[error("backup cleanup failed; backups preserved at {}", describe(.failures))]
    Cleanup {
        failures: Vec<(PathBuf, std::io::Error)>,
    },
    /// The requested change is active; only the removal of old backups failed.
    #[error("the operation completed, but {0}")]
    Committed(Box<Error>),
    #[error("{}: {source}", .path.display())]
    At {
        path: PathBuf,
        #[source]
        source: Box<Error>,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Names the file an error is about.
    pub(crate) fn at(self, path: &Path) -> Self {
        Self::At {
            path: path.to_path_buf(),
            source: Box::new(self),
        }
    }

    /// Marks a cleanup failure that happened after the change became active.
    pub(crate) fn committed(self) -> Self {
        Self::Committed(Box::new(self))
    }

    /// Formats the error with every cause that its own message does not already contain.
    pub fn report(&self) -> String {
        let mut message = self.to_string();
        let mut cause = std::error::Error::source(self);
        while let Some(error) = cause {
            let text = error.to_string();
            if !message.contains(&text) {
                message.push_str(": ");
                message.push_str(&text);
            }
            cause = error.source();
        }
        message
    }
}

fn describe(failures: &[(PathBuf, std::io::Error)]) -> String {
    failures
        .iter()
        .map(|(path, error)| format!("{} ({error})", path.display()))
        .collect::<Vec<_>>()
        .join(", ")
}
