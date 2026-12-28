use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn ensure_within(base: &Path, candidate: &Path) -> crate::Result<PathBuf> {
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

pub fn copy_atomic(base: &Path, source: &Path, candidate: &Path, mode: u32) -> crate::Result<()> {
    let destination = ensure_within(base, candidate)?;
    let parent = destination
        .parent()
        .ok_or_else(|| crate::Error::InvalidInput("destination has no parent".to_owned()))?;
    let canonical_base = base.canonicalize()?;
    let canonical_parent = parent.canonicalize()?;
    if !canonical_parent.starts_with(&canonical_base) {
        return Err(crate::Error::InvalidInput("path escapes base".to_owned()));
    }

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
