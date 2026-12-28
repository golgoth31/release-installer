use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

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
