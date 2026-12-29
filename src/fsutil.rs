use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use crate::{Error, Result};

/// Accepts paths that stay below any directory they are joined to, as far as their text shows.
/// Symlinks need `ensure_parent_within`.
pub fn ensure_relative(path: &Path) -> Result<()> {
    let safe = path
        .components()
        .all(|component| matches!(component, Component::Normal(_) | Component::CurDir));
    if safe {
        Ok(())
    } else {
        Err(Error::InvalidInput("unsafe path".to_owned()))
    }
}

pub(crate) fn ensure_absolute(path: &Path) -> Result<()> {
    let relative = path
        .strip_prefix("/")
        .map_err(|_| Error::InvalidInput(format!("path must be absolute: {}", path.display())))?;
    ensure_relative(relative)
}

/// Rejects a path whose parent directory resolves, through symlinks, to outside `base`.
pub(crate) fn ensure_parent_within(base: &Path, path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidInput(format!("path has no parent: {}", path.display())))?;
    if !parent.canonicalize()?.starts_with(base.canonicalize()?) {
        return Err(Error::InvalidInput(format!(
            "path escapes base: {}",
            path.display()
        )));
    }
    Ok(())
}

/// Resolves `.` and `..` without following symlinks.
pub(crate) fn absolute_normal(path: &Path) -> Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in std::path::absolute(path)?.components() {
        if component != Component::ParentDir {
            normalized.push(component);
        } else if !normalized.pop() {
            return Err(Error::InvalidInput("path escapes root".to_owned()));
        }
    }
    Ok(normalized)
}

/// Expands a leading `~` and rejects other relative paths.
pub(crate) fn expand_home(path: &Path, home: &Path) -> Result<PathBuf> {
    let expanded = match path.strip_prefix("~") {
        Ok(relative) => home.join(relative),
        Err(_) => path.to_path_buf(),
    };
    if !expanded.is_absolute() {
        return Err(Error::InvalidInput(
            "install path must be absolute or start with ~/".to_owned(),
        ));
    }
    Ok(expanded)
}

/// Returns `None` if nothing exists at `path`. Does not follow symlinks.
pub(crate) fn existing_metadata(path: &Path) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::Io(error)),
    }
}

/// `std::fs::rename` with the signature that the injectable transaction steps need.
pub(crate) fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    std::fs::remove_dir_all(path)
}

/// Tries to remove every directory and reports all of those that remain.
pub(crate) fn cleanup_directories<'a>(
    directories: impl IntoIterator<Item = &'a Path>,
    mut cleanup: impl FnMut(&Path) -> std::io::Result<()>,
) -> Result<()> {
    let failures: Vec<_> = directories
        .into_iter()
        .filter_map(|path| Some((path.to_path_buf(), cleanup(path).err()?)))
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Error::Cleanup { failures })
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidInput("destination has no parent".to_owned()))?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    persist(temporary, path, Some(mode))
}

/// Flushes a temporary file and renames it to its destination on the same filesystem.
pub(crate) fn persist(
    temporary: tempfile::NamedTempFile,
    destination: &Path,
    mode: Option<u32>,
) -> Result<()> {
    if let Some(mode) = mode {
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(mode))?;
    }
    temporary.as_file().sync_all()?;
    temporary
        .persist(destination)
        .map_err(|error| Error::Io(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::absolute_normal;

    #[test]
    fn absolute_normal_resolves_dots_without_touching_the_filesystem() {
        for (path, expected) in [
            ("/bin/../opt/./tool", Some("/opt/tool")),
            ("/a/b/../../c", Some("/c")),
            ("/a/../..", None),
        ] {
            let normalized = absolute_normal(Path::new(path)).ok();
            assert_eq!(normalized.as_deref(), expected.map(Path::new), "{path}");
        }
    }
}
