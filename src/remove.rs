use std::path::{Component, Path, PathBuf};

use crate::definitions::InstalledRelease;
use crate::release::{Release, default_link_path, versioned_binary_path};
use crate::{Error, Result};

pub fn remove(release: &Release, purge: bool) -> Result<()> {
    remove_with_rename(release, purge, |from, to| std::fs::rename(from, to))
}

pub(crate) fn remove_all(releases: &[Release], purge: bool) -> Result<()> {
    remove_all_with_rename(releases, purge, |from, to| std::fs::rename(from, to))
}

fn remove_with_rename<F>(release: &Release, purge: bool, rename: F) -> Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    remove_all_with_rename(std::slice::from_ref(release), purge, rename)
}

fn remove_all_with_rename<F>(releases: &[Release], purge: bool, mut rename: F) -> Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let targets: Vec<RemovalTarget> = releases
        .iter()
        .map(|release| RemovalPlan::new(release, purge))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .flat_map(|plan| plan.targets)
        .collect();
    let mut transaction = RemovalTransaction::new(targets)?;
    for index in 0..transaction.files.len() {
        if let Err(error) = transaction.stage(index, &mut rename) {
            return Err(transaction.rollback(error, &mut rename));
        }
    }
    transaction.commit()
}

struct RemovalPlan {
    targets: Vec<RemovalTarget>,
}

impl RemovalPlan {
    fn new(release: &Release, purge: bool) -> Result<Self> {
        let installed = release.load_manifest()?;
        validate_manifest(release, &installed)?;
        validate_absolute_base(&release.paths.install_dir)?;

        let binary_name =
            crate::template::render(&release.reference.spec.file.binary, &installed.spec)?;
        if binary_name != installed.spec.binary {
            return Err(Error::InvalidInput(
                "reference binary does not match the manifest".to_owned(),
            ));
        }

        let link_base = PathBuf::from(&installed.spec.path);
        validate_absolute_base(&link_base)?;
        let link_name =
            crate::template::render(&release.reference.spec.file.link, &installed.spec)?;
        let binary = versioned_binary_path(
            &link_base,
            &binary_name,
            &link_name,
            &installed.spec.version,
        )?;
        let link = default_link_path(&link_base, &binary_name, &link_name)?;

        let is_default =
            release.default_version()?.as_deref() == Some(installed.spec.version.as_str());
        if is_default && !purge {
            return Err(Error::InvalidInput("release is default".to_owned()));
        }
        let purge_default = is_default && purge;

        let mut targets = Vec::new();
        add_target(&mut targets, &binary, &link_base, true)?;
        if purge_default {
            // The user may already have deleted the link, as with the binary.
            add_target(&mut targets, &link, &link_base, true)?;
            add_target(
                &mut targets,
                &release.paths.default_file,
                &release.paths.install_dir,
                false,
            )?;
        }
        add_target(
            &mut targets,
            &release.paths.version_file,
            &release.paths.install_dir,
            false,
        )?;
        if purge_default && targets.iter().any(|target| target.path == link) {
            ensure_managed_link(&link, &binary)?;
        }

        Ok(Self { targets })
    }
}

struct RemovalTarget {
    path: PathBuf,
    root: PathBuf,
}

fn add_target(
    targets: &mut Vec<RemovalTarget>,
    path: &Path,
    root: &Path,
    missing_ok: bool,
) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_dir() {
                return Err(Error::InvalidInput(format!(
                    "removal destination is a directory: {}",
                    path.display()
                )));
            }
            ensure_contained(root, path)?;
            log::debug!("removing {}", path.display());
            targets.push(RemovalTarget {
                path: path.to_path_buf(),
                root: root.to_path_buf(),
            });
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && missing_ok => {
            ensure_missing_target_contained(root, path)?;
            Ok(())
        }
        Err(error) => Err(Error::Io(error)),
    }
}

fn ensure_missing_target_contained(root: &Path, path: &Path) -> Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    match std::fs::symlink_metadata(parent) {
        Ok(_) => ensure_contained(root, path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error)),
    }
}

fn ensure_contained(root: &Path, path: &Path) -> Result<()> {
    validate_absolute_base(root)?;
    let relative = path
        .strip_prefix(root)
        .map_err(|_| Error::InvalidInput(format!("path escapes base: {}", path.display())))?;
    crate::fsutil::ensure_within(root, relative)?;
    let parent = path.parent().ok_or_else(|| {
        Error::InvalidInput(format!(
            "removal destination has no parent: {}",
            path.display()
        ))
    })?;
    let canonical_root = root.canonicalize()?;
    let canonical_parent = parent.canonicalize()?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(Error::InvalidInput(format!(
            "path escapes base: {}",
            path.display()
        )));
    }
    Ok(())
}

struct StagedFile {
    target: RemovalTarget,
    directory: PathBuf,
    backup: PathBuf,
    staged: bool,
}

impl StagedFile {
    fn new(target: RemovalTarget) -> Result<Self> {
        let parent = target.path.parent().ok_or_else(|| {
            Error::InvalidInput(format!(
                "removal destination has no parent: {}",
                target.path.display()
            ))
        })?;
        let directory = tempfile::Builder::new()
            .prefix(".ri-remove-")
            .tempdir_in(parent)?
            .keep();
        let backup = directory.join("previous");
        Ok(Self {
            target,
            directory,
            backup,
            staged: false,
        })
    }
}

/// Must end in `commit` or `rollback`: there is no `Drop` rollback, and an early return would
/// leave the staged files in their backup directories.
#[must_use]
struct RemovalTransaction {
    files: Vec<StagedFile>,
}

impl RemovalTransaction {
    fn new(targets: Vec<RemovalTarget>) -> Result<Self> {
        let mut transaction = Self { files: Vec::new() };
        for target in targets {
            match StagedFile::new(target) {
                Ok(file) => transaction.files.push(file),
                Err(error) => {
                    return match transaction.cleanup() {
                        Ok(()) => Err(error),
                        Err(cleanup) => Err(Error::Rollback(format!(
                            "removal staging failed: {error}; backup cleanup also failed: {cleanup}"
                        ))),
                    };
                }
            }
        }
        Ok(transaction)
    }

    fn commit(self) -> Result<()> {
        self.commit_with_cleanup(|path| std::fs::remove_dir_all(path))
    }

    fn commit_with_cleanup<F>(mut self, mut cleanup: F) -> Result<()>
    where
        F: FnMut(&Path) -> std::io::Result<()>,
    {
        self.cleanup_with(&mut cleanup)
            .map_err(|error| Error::Committed(Box::new(error)))
    }

    fn cleanup(&mut self) -> Result<()> {
        self.cleanup_with(&mut |path| std::fs::remove_dir_all(path))
    }

    fn cleanup_with<F>(&mut self, cleanup: &mut F) -> Result<()>
    where
        F: FnMut(&Path) -> std::io::Result<()>,
    {
        crate::fsutil::cleanup_directories(
            self.files.iter().map(|file| file.directory.as_path()),
            cleanup,
        )?;
        self.files.clear();
        Ok(())
    }

    fn stage<F>(&mut self, index: usize, rename: &mut F) -> Result<()>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let file = &mut self.files[index];
        ensure_contained(&file.target.root, &file.target.path)?;
        rename(&file.target.path, &file.backup).map_err(Error::Io)?;
        file.staged = true;
        Ok(())
    }

    fn rollback<F>(mut self, operation: Error, rename: &mut F) -> Error
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let mut errors = Vec::new();
        for file in self.files.iter_mut().rev() {
            if !file.staged {
                continue;
            }
            let result = ensure_contained(&file.target.root, &file.target.path)
                .and_then(|_| rename(&file.backup, &file.target.path).map_err(Error::Io));
            match result {
                Ok(()) => file.staged = false,
                Err(error) => errors.push(format!("{}: {error}", file.target.path.display())),
            }
        }
        if errors.is_empty() {
            return match self.cleanup() {
                Ok(()) => operation,
                Err(cleanup) => Error::Rollback(format!(
                    "{operation}; backup cleanup after removal rollback also failed: {cleanup}"
                )),
            };
        }

        let backups = self
            .files
            .iter()
            .filter(|file| file.staged)
            .map(|file| file.directory.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        Error::Rollback(format!(
            "removal failed: {operation}; rollback failed: {}; previous files preserved at {backups}",
            errors.join("; ")
        ))
    }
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

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{RemovalTarget, RemovalTransaction, remove_all_with_rename, remove_with_rename};
    use crate::config::Config;
    use crate::definitions::Reference;
    use crate::release::Release;

    const VERSION: &str = "v1.2.3";

    struct Fixture {
        _temp: tempfile::TempDir,
        home: PathBuf,
        config: Config,
        manifest_bytes: Vec<u8>,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let config = Config::defaults(&home);
            std::fs::create_dir_all(&config.references.dir).unwrap();
            let reference: Reference =
                serde_yaml::from_str(include_str!("../tests/fixtures/reference.yaml")).unwrap();
            std::fs::write(
                config.references.dir.join("hugo.yaml"),
                serde_yaml::to_string(&reference).unwrap(),
            )
            .unwrap();
            let release = Release::new(&config, "hugo", VERSION).unwrap();
            std::fs::create_dir_all(&release.paths.install_dir).unwrap();
            std::fs::create_dir_all(home.join("bin")).unwrap();
            let mut installed = release.installed.clone();
            installed.spec.os = "linux".to_owned();
            installed.spec.arch = "amd64".to_owned();
            installed.spec.path = home.join("bin").to_string_lossy().into_owned();
            installed.spec.default = true;
            let manifest_bytes = serde_yaml::to_string(&installed).unwrap().into_bytes();
            std::fs::write(&release.paths.version_file, &manifest_bytes).unwrap();
            std::fs::write(home.join("bin").join(format!("hugo_{VERSION}")), b"binary").unwrap();
            std::fs::write(&release.paths.default_file, VERSION).unwrap();
            std::os::unix::fs::symlink(
                home.join("bin").join(format!("hugo_{VERSION}")),
                home.join("bin/hugo"),
            )
            .unwrap();

            Self {
                _temp: temp,
                home,
                config,
                manifest_bytes,
            }
        }

        fn release(&self) -> Release {
            Release::new(&self.config, "hugo", VERSION).unwrap()
        }

        fn binary(&self) -> PathBuf {
            self.home.join("bin").join(format!("hugo_{VERSION}"))
        }

        fn manifest(&self) -> PathBuf {
            self.config
                .releases
                .dir
                .join("hugo")
                .join(format!("{VERSION}.yaml"))
        }

        fn assert_installed(&self, fail_at: usize) {
            assert_eq!(std::fs::read(self.binary()).unwrap(), b"binary");
            assert_eq!(
                std::fs::read(self.manifest()).unwrap(),
                self.manifest_bytes,
                "manifest changed after failure at rename {fail_at}"
            );
            assert_eq!(
                std::fs::read_to_string(self.config.releases.dir.join("hugo/default")).unwrap(),
                VERSION
            );
            assert_eq!(
                std::fs::read_link(self.home.join("bin/hugo")).unwrap(),
                self.binary()
            );
            for base in [self.config.releases.dir.join("hugo"), self.home.join("bin")] {
                let leftovers: Vec<_> = std::fs::read_dir(base)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name())
                    .filter(|name| name.to_string_lossy().starts_with(".ri-remove-"))
                    .collect();
                assert!(
                    leftovers.is_empty(),
                    "staging artifacts remain after failure at rename {fail_at}: {leftovers:?}"
                );
            }
        }
    }

    #[test]
    fn late_staging_failures_roll_back_every_previously_staged_file() {
        for fail_at in 2..=4 {
            let fixture = Fixture::new();
            let release = fixture.release();
            let mut calls = 0;

            let result = remove_with_rename(&release, true, |from: &Path, to: &Path| {
                calls += 1;
                if calls == fail_at {
                    Err(std::io::Error::other("injected late removal failure"))
                } else {
                    std::fs::rename(from, to)
                }
            });

            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("injected late removal failure"),
                "failure at rename {fail_at} was not reported"
            );
            fixture.assert_installed(fail_at);
        }
    }

    #[test]
    fn commit_cleanup_failure_is_checked_and_preserves_the_backup() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let target = root.join("binary");
        std::fs::write(&target, b"old-binary").unwrap();
        let mut transaction = RemovalTransaction::new(vec![RemovalTarget {
            path: target.clone(),
            root: root.clone(),
        }])
        .unwrap();
        let backup = transaction.files[0].directory.clone();
        transaction
            .stage(0, &mut |from, to| std::fs::rename(from, to))
            .unwrap();

        let error = transaction
            .commit_with_cleanup(|_| Err(std::io::Error::other("injected removal cleanup failure")))
            .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("injected removal cleanup failure")
        );
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert!(!target.exists());
        assert_eq!(
            std::fs::read(backup.join("previous")).unwrap(),
            b"old-binary"
        );
    }

    struct MultiFixture {
        _temp: tempfile::TempDir,
        home: PathBuf,
        config: Config,
        manifests: Vec<Vec<u8>>,
    }

    impl MultiFixture {
        const VERSIONS: [&'static str; 2] = ["v1.0.0", VERSION];

        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let config = Config::defaults(&home);
            std::fs::create_dir_all(&config.references.dir).unwrap();
            std::fs::create_dir_all(home.join("bin")).unwrap();
            let reference: Reference =
                serde_yaml::from_str(include_str!("../tests/fixtures/reference.yaml")).unwrap();
            std::fs::write(
                config.references.dir.join("hugo.yaml"),
                serde_yaml::to_string(&reference).unwrap(),
            )
            .unwrap();

            let mut manifests = Vec::new();
            for version in Self::VERSIONS {
                let release = Release::new(&config, "hugo", version).unwrap();
                std::fs::create_dir_all(&release.paths.install_dir).unwrap();
                let mut installed = release.installed.clone();
                installed.spec.os = "linux".to_owned();
                installed.spec.arch = "amd64".to_owned();
                installed.spec.path = home.join("bin").to_string_lossy().into_owned();
                let manifest = serde_yaml::to_string(&installed).unwrap().into_bytes();
                std::fs::write(&release.paths.version_file, &manifest).unwrap();
                std::fs::write(
                    home.join("bin").join(format!("hugo_{version}")),
                    format!("binary-{version}"),
                )
                .unwrap();
                manifests.push(manifest);
            }

            Self {
                _temp: temp,
                home,
                config,
                manifests,
            }
        }

        fn releases(&self) -> Vec<Release> {
            Self::VERSIONS
                .iter()
                .map(|version| Release::new(&self.config, "hugo", version).unwrap())
                .collect()
        }

        fn binary(&self, version: &str) -> PathBuf {
            self.home.join("bin").join(format!("hugo_{version}"))
        }

        fn manifest(&self, version: &str) -> PathBuf {
            self.config
                .releases
                .dir
                .join("hugo")
                .join(format!("{version}.yaml"))
        }

        fn assert_installed(&self) {
            for (version, manifest) in Self::VERSIONS.iter().zip(&self.manifests) {
                assert_eq!(
                    std::fs::read(self.binary(version)).unwrap(),
                    format!("binary-{version}").as_bytes()
                );
                assert_eq!(std::fs::read(self.manifest(version)).unwrap(), *manifest);
            }
            let leftovers: Vec<_> = std::fs::read_dir(self.config.releases.dir.join("hugo"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .filter(|name| name.to_string_lossy().starts_with(".ri-remove-"))
                .collect();
            assert!(
                leftovers.is_empty(),
                "staging artifacts remain: {leftovers:?}"
            );
        }
    }

    #[test]
    fn later_version_failure_rolls_back_the_whole_clean() {
        let fixture = MultiFixture::new();
        let releases = fixture.releases();
        let mut calls = 0;

        let result = remove_all_with_rename(&releases, false, |from: &Path, to: &Path| {
            calls += 1;
            if calls == 4 {
                Err(std::io::Error::other("injected later-version failure"))
            } else {
                std::fs::rename(from, to)
            }
        });

        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("injected later-version failure")
        );
        assert_eq!(calls, 7, "three staged files and three rollbacks");
        fixture.assert_installed();
    }

    #[test]
    fn failed_rollback_keeps_and_reports_the_backup() {
        let fixture = Fixture::new();
        let mut calls = 0;

        // The binary is staged, staging the link fails, and so does restoring the binary.
        let error = remove_with_rename(&fixture.release(), true, |from: &Path, to: &Path| {
            calls += 1;
            if calls == 1 {
                std::fs::rename(from, to)
            } else {
                Err(std::io::Error::other("injected failure"))
            }
        })
        .unwrap_err()
        .to_string();

        let backup = std::fs::read_dir(fixture.home.join("bin"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("previous").is_file())
            .expect("the only copy of the binary was deleted");
        assert_eq!(std::fs::read(backup.join("previous")).unwrap(), b"binary");
        assert!(error.contains(&backup.display().to_string()), "{error}");
    }
}
