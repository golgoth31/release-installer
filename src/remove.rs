use std::path::{Component, Path, PathBuf};

use crate::definitions::{InstalledRelease, load_installed};
use crate::release::{Release, default_link_path, versioned_binary_path};
use crate::{Error, Result};

pub fn remove(release: &Release, purge: bool) -> Result<()> {
    let installed = load_installed(&release.paths.version_file)?;
    validate_manifest(release, &installed)?;
    validate_absolute_base(&release.paths.install_dir)?;

    let binary_name =
        crate::template::render(&release.reference.spec.file.binary, &installed.spec)?;
    let binary = versioned_binary_path(
        &release.paths.install_dir,
        &binary_name,
        &installed.spec.version,
    )?;
    if binary_name != installed.spec.binary {
        return Err(Error::InvalidInput(
            "reference binary does not match the manifest".to_owned(),
        ));
    }

    let link_base = PathBuf::from(&installed.spec.path);
    validate_absolute_base(&link_base)?;
    let link_name = crate::template::render(&release.reference.spec.file.link, &installed.spec)?;
    let link = default_link_path(&link_base, &binary_name, &link_name)?;

    let is_default = release.default_version()?.as_deref() == Some(installed.spec.version.as_str());
    if is_default && !purge {
        return Err(Error::InvalidInput("release is default".to_owned()));
    }
    let purge_default = is_default && purge;
    if purge_default {
        ensure_managed_link(&link, &binary)?;
    }

    remove_binary(&binary)?;
    if purge_default {
        std::fs::remove_file(&link)?;
        std::fs::remove_file(&release.paths.default_file)?;
    }
    std::fs::remove_file(&release.paths.version_file)?;
    Ok(())
}

fn validate_manifest(release: &Release, installed: &InstalledRelease) -> Result<()> {
    if installed.metadata.name != release.installed.metadata.name {
        return Err(Error::InvalidInput(
            "manifest release does not match the requested release".to_owned(),
        ));
    }
    if installed.spec.version.is_empty() || installed.spec.version != release.installed.spec.version
    {
        return Err(Error::InvalidInput(
            "manifest version does not match the requested version".to_owned(),
        ));
    }
    Ok(())
}

fn validate_absolute_base(base: &Path) -> Result<()> {
    if !base.is_absolute() {
        return Err(Error::InvalidInput(format!(
            "path must be absolute: {}",
            base.display()
        )));
    }
    let relative = base
        .strip_prefix(Path::new("/"))
        .map_err(|_| Error::InvalidInput(format!("path must be absolute: {}", base.display())))?;
    crate::fsutil::ensure_within(Path::new("/"), relative)
}

fn ensure_managed_link(link: &Path, binary: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(link)?;
    if !metadata.file_type().is_symlink() {
        return Err(unmanaged_link(link));
    }
    let target = std::fs::read_link(link)?;
    let parent = link.parent().ok_or_else(|| {
        Error::InvalidInput(format!("default link has no parent: {}", link.display()))
    })?;
    if absolute_normal(&parent.join(target))? != absolute_normal(binary)? {
        return Err(unmanaged_link(link));
    }
    Ok(())
}

fn unmanaged_link(link: &Path) -> Error {
    Error::InvalidInput(format!("unmanaged default link: {}", link.display()))
}

fn absolute_normal(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::RootDir => normalized.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(Error::InvalidInput("path escapes root".to_owned()));
                }
            }
            Component::Normal(value) => normalized.push(value),
            Component::Prefix(_) => {
                return Err(Error::InvalidInput("unsafe path prefix".to_owned()));
            }
        }
    }
    Ok(normalized)
}

fn remove_binary(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error)),
    }
}
