use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn ensure_within(base: &Path, candidate: &Path) -> crate::Result<()> {
    checked_destination(base, candidate).map(|_| ())
}

fn checked_destination(base: &Path, candidate: &Path) -> crate::Result<PathBuf> {
    for component in candidate.components() {
        match component {
            std::path::Component::Normal(_) | std::path::Component::CurDir => {}
            _ => {
                return Err(crate::Error::InvalidInput("unsafe path".to_owned()));
            }
        }
    }
    let full = base.join(candidate);
    if !full.starts_with(base) {
        return Err(crate::Error::InvalidInput("path escapes base".to_owned()));
    }
    Ok(full)
}

/// Atomically copies to a destination whose parent has already been created.
///
/// Callers with a containment base must check that base explicitly before copying.
pub fn copy_atomic(source: &Path, destination: &Path, mode: u32) -> crate::Result<()> {
    copy_atomic_file(source, destination, mode)
}

/// Base-aware copy for crate callers that can identify the containment root.
pub(crate) fn copy_atomic_within(
    base: &Path,
    source: &Path,
    candidate: &Path,
    mode: u32,
) -> crate::Result<()> {
    let destination = checked_destination(base, candidate)?;
    let parent = destination
        .parent()
        .ok_or_else(|| crate::Error::InvalidInput("destination has no parent".to_owned()))?;
    let canonical_base = base.canonicalize()?;
    let canonical_parent = parent.canonicalize()?;
    if !canonical_parent.starts_with(&canonical_base) {
        return Err(crate::Error::InvalidInput("path escapes base".to_owned()));
    }

    copy_atomic_file(source, &destination, mode)
}

fn copy_atomic_file(source: &Path, destination: &Path, mode: u32) -> crate::Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| crate::Error::InvalidInput("destination has no parent".to_owned()))?;
    let mut input = std::fs::File::open(source)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    std::io::copy(&mut input, &mut temporary)?;
    temporary.as_file().sync_all()?;
    let mut permissions = temporary.as_file().metadata()?.permissions();
    permissions.set_mode(mode);
    temporary.as_file().set_permissions(permissions)?;
    temporary
        .persist(destination)
        .map_err(|error| crate::Error::Io(error.error))?;
    Ok(())
}

/// Tries to remove every directory and reports all of those that remain.
pub(crate) fn cleanup_directories<'a>(
    directories: impl IntoIterator<Item = &'a Path>,
    mut cleanup: impl FnMut(&Path) -> std::io::Result<()>,
) -> crate::Result<()> {
    let failures: Vec<_> = directories
        .into_iter()
        .filter_map(|path| Some((path.to_path_buf(), cleanup(path).err()?)))
        .collect();
    if failures.is_empty() {
        Ok(())
    } else {
        Err(crate::Error::Cleanup { failures })
    }
}

pub fn atomic_write(path: &Path, bytes: &[u8], mode: u32) -> crate::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| crate::Error::InvalidInput("destination has no parent".to_owned()))?;
    std::fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file().sync_all()?;
    let mut permissions = temporary.as_file().metadata()?.permissions();
    permissions.set_mode(mode);
    temporary.as_file().set_permissions(permissions)?;
    temporary
        .persist(path)
        .map_err(|error| crate::Error::Io(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use super::copy_atomic_within;

    #[test]
    fn base_aware_copy_preserves_the_source_and_applies_the_mode() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let parent = base.join("nested");
        std::fs::create_dir_all(&parent).unwrap();
        let source = temp.path().join("source");
        let destination = parent.join("destination");
        std::fs::write(&source, b"new contents").unwrap();

        copy_atomic_within(&base, &source, Path::new("nested/destination"), 0o640).unwrap();

        assert_eq!(std::fs::read(&source).unwrap(), b"new contents");
        assert_eq!(std::fs::read(&destination).unwrap(), b"new contents");
        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
    }

    #[test]
    fn base_aware_copy_rejects_a_parent_that_canonicalizes_outside_the_base() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("base");
        let outside = temp.path().join("outside");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, base.join("link")).unwrap();
        let source = temp.path().join("source");
        std::fs::write(&source, b"contents").unwrap();

        assert!(matches!(
            copy_atomic_within(&base, &source, Path::new("link/escape"), 0o600),
            Err(crate::Error::InvalidInput(_))
        ));
        assert!(!outside.join("escape").exists());
    }
}
