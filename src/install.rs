use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256, Sha512};

use crate::definitions::InstalledRelease;
use crate::fsutil::{atomic_write, cleanup_directories, copy_atomic_within, ensure_within};
use crate::release::{Release, default_link_path, versioned_binary_path};
use crate::{Error, Result, archive, network, template};

const BINARY_MODE: u32 = 0o750;
const MANIFEST_MODE: u32 = 0o600;

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub os: String,
    pub arch: String,
    pub path: PathBuf,
    pub default: bool,
    pub force: bool,
}

pub(crate) struct InstallReport {
    pub(crate) release_name: String,
    pub(crate) version: String,
    pub(crate) os: String,
    pub(crate) arch: String,
    pub(crate) default: bool,
    pub(crate) default_requested: bool,
    pub(crate) path: PathBuf,
    pub(crate) archive_url: String,
    pub(crate) checksum_url: Option<String>,
    pub(crate) binary_destination: PathBuf,
    pub(crate) link_destination: PathBuf,
    pub(crate) reused: bool,
}

impl InstallReport {
    fn new(
        plan: &InstallPlan,
        installed: &InstalledRelease,
        reused: bool,
        default_activated: bool,
    ) -> Self {
        Self {
            release_name: installed.metadata.name.clone(),
            version: installed.spec.version.clone(),
            os: installed.spec.os.clone(),
            arch: installed.spec.arch.clone(),
            default: default_activated,
            default_requested: plan.default_requested,
            path: PathBuf::from(&installed.spec.path),
            archive_url: plan.asset_url.clone(),
            checksum_url: plan.checksum.as_ref().map(|checksum| checksum.url.clone()),
            binary_destination: plan.binary_destination.clone(),
            link_destination: plan.link_destination.clone(),
            reused,
        }
    }
}

pub async fn install(release: &mut Release, options: &InstallOptions, home: &Path) -> Result<()> {
    install_with_report(release, options, home)
        .await
        .map(|_| ())
}

/// Installs a release after `check` accepts the binary, which it sees before activation.
pub(crate) async fn install_checked(
    release: &mut Release,
    options: &InstallOptions,
    home: &Path,
    check: impl AsyncFnOnce(&Path) -> Result<()>,
) -> Result<()> {
    install_with(release, options, home, check, DefaultIo::REAL)
        .await
        .map(|_| ())
}

pub(crate) async fn install_with_report(
    release: &mut Release,
    options: &InstallOptions,
    home: &Path,
) -> Result<InstallReport> {
    install_with(release, options, home, async |_| Ok(()), DefaultIo::REAL).await
}

/// Order matters: everything that can fail without touching the installation comes first.
/// Then the previous files are backed up, the binary, the manifest, the link and the `default`
/// file are activated, and the backups are deleted. An error in between must go through
/// `PendingSwap::fail_and_rollback`.
///
/// The binary is staged below the install path and the manifest below the state directory,
/// because these can be different filesystems and activation renames the staged files.
async fn install_with(
    release: &mut Release,
    options: &InstallOptions,
    home: &Path,
    check: impl AsyncFnOnce(&Path) -> Result<()>,
    default_io: DefaultIo,
) -> Result<InstallReport> {
    let plan = InstallPlan::new(release, options, home)?;
    let existing = preflight_existing(&plan, options.force)?;
    let default_activated = if existing.is_some() {
        options.default
    } else {
        plan.installed.spec.default
    };
    if default_activated {
        validate_default_destination(&plan, home)?;
    }

    if let Some(installed) = existing {
        check(&plan.binary_destination).await?;
        release.installed = reuse_existing(&plan, installed, default_activated, home, default_io)?;
        return Ok(InstallReport::new(
            &plan,
            &release.installed,
            true,
            default_activated,
        ));
    }

    create_link_base(&plan)?;
    create_relative_parent(&plan.link_base, &plan.binary_destination)?;
    if default_activated {
        create_link_parent(&plan)?;
    }

    let staging = tempfile::Builder::new()
        .prefix(".ri-install-")
        .tempdir_in(&plan.link_base)?;
    let binary_staging = tempfile::Builder::new()
        .prefix(".ri-install-binary-")
        .tempdir_in(&plan.link_base)?;
    let client = network::client()?;

    let asset = staging.path().join("asset").join(&plan.asset_relative);
    network::download(&client, &plan.asset_url, &asset).await?;
    if let Some(checksum) = &plan.checksum {
        let file = staging.path().join("checksum").join(&checksum.relative);
        network::download(&client, &checksum.url, &file).await?;
        verify_checksum(&asset, &file, &plan.asset_relative, checksum.format)?;
    }

    let extracted = stage_binary(&plan, staging.path(), &asset)?;
    let staged_binary = binary_staging
        .path()
        .join("swap")
        .join(&plan.binary_relative);
    create_relative_parent(&plan.link_base, &staged_binary)?;
    let staged_candidate = staged_binary
        .strip_prefix(&plan.link_base)
        .map_err(|_| Error::InvalidInput("staged binary escapes destination".to_owned()))?;
    copy_atomic_within(&plan.link_base, &extracted, staged_candidate, BINARY_MODE)?;

    check(&staged_binary).await?;

    create_install_dir(&plan.install_dir)?;
    create_relative_parent(&plan.install_dir, &plan.manifest_destination)?;
    let (_manifest_staging, staged_manifest) =
        stage_manifest(&plan.install_dir, &plan.manifest_bytes)?;
    ensure_rename_destination(&plan.link_base, &plan.binary_destination)?;
    ensure_rename_destination(&plan.install_dir, &plan.manifest_destination)?;
    log::debug!(
        "activating {} and {}",
        plan.binary_destination.display(),
        plan.manifest_destination.display()
    );
    let pending = PendingSwap::activate(
        &plan.link_base,
        &staged_binary,
        &plan.binary_destination,
        &plan.install_dir,
        &staged_manifest,
        &plan.manifest_destination,
    )?;

    let link_backup = if default_activated {
        match activate_default(&plan, home, default_io) {
            Ok(backup) => Some(backup),
            Err(error) => return Err(pending.fail_and_rollback(error)),
        }
    } else {
        None
    };

    let report = InstallReport::new(&plan, &plan.installed, false, default_activated);
    commit_install(pending, link_backup)?;
    release.installed = plan.installed;
    Ok(report)
}

fn preflight_existing(plan: &InstallPlan, force: bool) -> Result<Option<InstalledRelease>> {
    let binary = existing_metadata(&plan.binary_destination)?;
    let manifest = existing_metadata(&plan.manifest_destination)?;
    if force || (binary.is_none() && manifest.is_none()) {
        return Ok(None);
    }

    let (Some(binary), Some(manifest)) = (binary, manifest) else {
        return Err(Error::InvalidInput(format!(
            "incomplete existing installation at {} and {}; use --force to replace partial state",
            plan.binary_destination.display(),
            plan.manifest_destination.display()
        )));
    };
    if !binary.file_type().is_file() || !manifest.file_type().is_file() {
        return Err(Error::InvalidInput(format!(
            "existing binary and manifest must both be regular files, not symlinks: {} and {}; use --force to replace them",
            plan.binary_destination.display(),
            plan.manifest_destination.display()
        )));
    }

    let installed = crate::definitions::load_installed(&plan.manifest_destination)?;
    validate_reuse_manifest(plan, &installed)?;
    Ok(Some(installed))
}

fn existing_metadata(path: &Path) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::Io(error)),
    }
}

fn validate_reuse_manifest(plan: &InstallPlan, installed: &InstalledRelease) -> Result<()> {
    let expected = &plan.installed;
    let matches = installed.metadata.name == expected.metadata.name
        && installed.spec.version == expected.spec.version
        && installed.spec.os == expected.spec.os
        && installed.spec.arch == expected.spec.arch
        && installed.spec.path == expected.spec.path
        && installed.spec.binary == expected.spec.binary;
    if !matches {
        return Err(Error::InvalidInput(format!(
            "existing manifest does not match the requested release, version, platform, binary, or path: {}; use --force to replace it",
            plan.manifest_destination.display()
        )));
    }
    Ok(())
}

fn reuse_existing(
    plan: &InstallPlan,
    mut installed: InstalledRelease,
    default_requested: bool,
    home: &Path,
    default_io: DefaultIo,
) -> Result<InstalledRelease> {
    if !default_requested {
        return Ok(installed);
    }

    if installed.spec.default {
        create_link_parent(plan)?;
        let backup = activate_default(plan, home, default_io)?;
        backup.cleanup().map_err(committed)?;
        return Ok(installed);
    }

    installed.spec.default = true;
    installed.validate()?;
    let manifest_bytes =
        crate::go_yaml::to_string(&installed, crate::go_yaml::Style::V2)?.into_bytes();
    create_link_parent(plan)?;
    let (_staging, staged_manifest) = stage_manifest(&plan.install_dir, &manifest_bytes)?;
    ensure_rename_destination(&plan.install_dir, &plan.manifest_destination)?;
    let pending = PendingSwap::activate_manifest(
        &plan.install_dir,
        &staged_manifest,
        &plan.manifest_destination,
    )?;
    let backup = match activate_default(plan, home, default_io) {
        Ok(backup) => backup,
        Err(error) => return Err(pending.fail_and_rollback(error)),
    };
    commit_install(pending, Some(backup))?;
    Ok(installed)
}

/// The staged file only exists while the returned directory guard is alive.
fn stage_manifest(install_dir: &Path, bytes: &[u8]) -> Result<(tempfile::TempDir, PathBuf)> {
    let staging = tempfile::Builder::new()
        .prefix(".ri-install-")
        .tempdir_in(install_dir)?;
    let staged = staging.path().join("manifest.yaml");
    atomic_write(&staged, bytes, MANIFEST_MODE)?;
    Ok((staging, staged))
}

fn committed(error: Error) -> Error {
    Error::Committed(Box::new(error))
}

fn commit_install(pending: PendingSwap, link_backup: Option<LinkBackup>) -> Result<()> {
    let pending_result = pending.commit();
    let link_result = match link_backup {
        Some(backup) => backup.cleanup(),
        None => Ok(()),
    };
    let mut failures = Vec::new();
    for result in [pending_result, link_result] {
        match result {
            Ok(()) => {}
            Err(Error::Cleanup { failures: more }) => failures.extend(more),
            Err(error) => return Err(committed(error)),
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(committed(Error::Cleanup { failures }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallMode {
    File,
    Archive,
    Pkg,
}

impl InstallMode {
    fn parse(mode: &str) -> Result<Self> {
        match mode {
            "file" => Ok(Self::File),
            "archive" => Ok(Self::Archive),
            "pkg" => Ok(Self::Pkg),
            _ => Err(Error::InvalidInput(format!("unknown release mode: {mode}"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChecksumFormat {
    Sha256,
    Sha512,
}

impl ChecksumFormat {
    fn parse(format: &str) -> Result<Self> {
        match format.to_ascii_lowercase().as_str() {
            "sha256" => Ok(Self::Sha256),
            "sha512" => Ok(Self::Sha512),
            _ => Err(Error::InvalidInput(format!(
                "unsupported checksum format: {format}"
            ))),
        }
    }

    fn hex_length(self) -> usize {
        match self {
            Self::Sha256 => 64,
            Self::Sha512 => 128,
        }
    }

    fn digest(self, path: &Path) -> Result<String> {
        match self {
            Self::Sha256 => digest_file::<Sha256>(path),
            Self::Sha512 => digest_file::<Sha512>(path),
        }
    }
}

struct ChecksumPlan {
    url: String,
    relative: PathBuf,
    format: ChecksumFormat,
}

struct InstallPlan {
    config: crate::config::Config,
    default_requested: bool,
    installed: InstalledRelease,
    manifest_bytes: Vec<u8>,
    install_dir: PathBuf,
    asset_url: String,
    asset_relative: PathBuf,
    checksum: Option<ChecksumPlan>,
    mode: InstallMode,
    binary_name: String,
    binary_path: PathBuf,
    binary_relative: PathBuf,
    binary_destination: PathBuf,
    manifest_destination: PathBuf,
    default_file: PathBuf,
    link_base: PathBuf,
    link_destination: PathBuf,
    version: String,
}

impl InstallPlan {
    fn new(release: &Release, options: &InstallOptions, home: &Path) -> Result<Self> {
        let mut installed = release.installed.clone();
        if installed.spec.version.trim().is_empty() {
            return Err(Error::InvalidInput("version must not be empty".to_owned()));
        }
        let available = &release.reference.spec.available;
        let name = &release.installed.metadata.name;
        installed.spec.os = map_os(name, &options.os, &available.os)?;
        installed.spec.arch = map_arch(name, &options.arch, &available.arch)?;
        let link_base = expand_home(&options.path, home)?;
        validate_absolute(&link_base)?;
        installed.spec.path = link_base.to_string_lossy().into_owned();
        let default_missing = match std::fs::symlink_metadata(&release.paths.default_file) {
            Ok(_) => false,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => return Err(Error::Io(error)),
        };
        installed.spec.default = options.default || default_missing;
        installed.spec.binary = release.reference.spec.file.binary.clone();

        let asset_base = template::render(&release.reference.spec.file.url, &installed.spec)?;
        let asset_relative = required_relative(
            &template::render(&release.reference.spec.file.src, &installed.spec)?,
            "source",
        )?;
        let asset_url = join_url(&asset_base, &asset_relative);
        let checksum_base =
            template::render(&release.reference.spec.checksum.url, &installed.spec)?;
        let checksum_file =
            template::render(&release.reference.spec.checksum.file, &installed.spec)?;
        let checksum_format =
            template::render(&release.reference.spec.checksum.format, &installed.spec)?;
        let checksum = if release.reference.spec.checksum.check {
            let format = ChecksumFormat::parse(&checksum_format)?;
            let relative = required_relative(&checksum_file, "checksum file")?;
            Some(ChecksumPlan {
                url: join_url(&checksum_base, &relative),
                relative,
                format,
            })
        } else {
            if !checksum_file.is_empty() {
                ensure_relative(Path::new(&checksum_file))?;
            }
            None
        };
        let binary_path = relative_path(
            &template::render(&release.reference.spec.file.binary_path, &installed.spec)?,
            "binary path",
        )?;
        let binary_name = required_relative(
            &template::render(&release.reference.spec.file.binary, &installed.spec)?,
            "binary name",
        )?
        .to_string_lossy()
        .into_owned();
        let mode = InstallMode::parse(&template::render(
            &release.reference.spec.file.mode,
            &installed.spec,
        )?)?;
        let link = template::render(&release.reference.spec.file.link, &installed.spec)?;
        installed.spec.binary = binary_name.clone();
        installed.validate()?;

        let version = installed.spec.version.clone();
        let binary_destination = versioned_binary_path(&link_base, &binary_name, &link, &version)?;
        let binary_relative = binary_destination
            .strip_prefix(&link_base)
            .map_err(|_| Error::InvalidInput("binary escapes destination".to_owned()))?
            .to_path_buf();
        let manifest_relative = release
            .paths
            .version_file
            .strip_prefix(&release.paths.install_dir)
            .map_err(|_| Error::InvalidInput("manifest escapes install directory".to_owned()))?
            .to_path_buf();
        ensure_relative(&manifest_relative)?;
        ensure_relative(
            release
                .paths
                .default_file
                .strip_prefix(&release.paths.install_dir)
                .map_err(|_| {
                    Error::InvalidInput("default file escapes install directory".to_owned())
                })?,
        )?;
        let link_destination = default_link_path(&link_base, &binary_name, &link)?;
        let manifest_bytes =
            crate::go_yaml::to_string(&installed, crate::go_yaml::Style::V2)?.into_bytes();

        Ok(Self {
            config: release.config.clone(),
            default_requested: options.default,
            installed,
            manifest_bytes,
            install_dir: release.paths.install_dir.clone(),
            asset_url,
            asset_relative,
            checksum,
            mode,
            binary_name,
            binary_path,
            binary_relative,
            binary_destination,
            manifest_destination: release.paths.version_file.clone(),
            default_file: release.paths.default_file.clone(),
            link_base,
            link_destination,
            version,
        })
    }
}

fn map_os(
    release: &str,
    requested: &str,
    available: &crate::definitions::OsMapping,
) -> Result<String> {
    let mapped = match requested.to_ascii_lowercase().as_str() {
        "linux" => &available.linux,
        "darwin" => &available.darwin,
        "windows" => &available.windows,
        _ => return Err(Error::InvalidInput(format!("unknown os: {requested}"))),
    };
    require_available(release, "os", requested, mapped)
}

fn map_arch(
    release: &str,
    requested: &str,
    available: &crate::definitions::ArchMapping,
) -> Result<String> {
    let mapped = match requested.to_ascii_lowercase().as_str() {
        "amd64" => &available.amd64,
        "arm64" => &available.arm64,
        "arm" => &available.arm,
        "386" => &available.i386,
        _ => return Err(Error::InvalidInput(format!("unknown arch: {requested}"))),
    };
    require_available(release, "arch", requested, mapped)
}

/// Definitions leave out the platforms that upstream does not publish.
fn require_available(release: &str, kind: &str, requested: &str, mapped: &str) -> Result<String> {
    if mapped.is_empty() {
        return Err(Error::InvalidInput(format!(
            "{release} is not available for {kind} {requested}"
        )));
    }
    Ok(mapped.to_owned())
}

fn expand_home(path: &Path, home: &Path) -> Result<PathBuf> {
    if path == Path::new("~") {
        return Ok(home.to_path_buf());
    }
    if let Ok(relative) = path.strip_prefix("~") {
        return Ok(home.join(relative));
    }
    if !path.is_absolute() {
        return Err(Error::InvalidInput(
            "install path must be absolute or start with ~/".to_owned(),
        ));
    }
    Ok(path.to_path_buf())
}

fn validate_absolute(path: &Path) -> Result<()> {
    let relative = path
        .strip_prefix(Path::new("/"))
        .map_err(|_| Error::InvalidInput(format!("path is not absolute: {}", path.display())))?;
    ensure_relative(relative)
}

fn required_relative(value: &str, field: &str) -> Result<PathBuf> {
    if value.trim().is_empty() {
        return Err(Error::InvalidInput(format!("{field} must not be empty")));
    }
    relative_path(value, field)
}

fn relative_path(value: &str, field: &str) -> Result<PathBuf> {
    let path = PathBuf::from(value);
    ensure_relative(&path)
        .map_err(|error| Error::InvalidInput(format!("invalid {field} {value:?}: {error}")))?;
    Ok(path)
}

fn ensure_relative(path: &Path) -> Result<()> {
    ensure_within(Path::new("/"), path)
}

fn join_url(base: &str, relative: &Path) -> String {
    let path = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    format!("{}/{}", base.trim_end_matches('/'), path)
}

fn stage_binary(plan: &InstallPlan, staging: &Path, asset: &Path) -> Result<PathBuf> {
    if plan.mode == InstallMode::File {
        return Ok(asset.to_path_buf());
    }

    let extraction_root = staging.join("extracted");
    let relative = plan.binary_path.join(&plan.binary_name);
    ensure_within(&extraction_root, &relative)?;
    let destination = extraction_root.join(&relative);
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if plan.mode == InstallMode::Archive {
        archive::extract_archive(asset, &relative, &destination)?;
        return Ok(destination);
    }
    let basename = Path::new(&plan.binary_name)
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| Error::InvalidInput("binary name is not UTF-8".to_owned()))?;
    archive::extract_pkg_file(asset, basename, &destination)?;
    Ok(destination)
}

fn verify_checksum(
    asset: &Path,
    checksum_file: &Path,
    asset_relative: &Path,
    format: ChecksumFormat,
) -> Result<()> {
    let contents = std::fs::read_to_string(checksum_file)?;
    let expected = checksum_entry(&contents, asset_relative, format)?;
    let actual = format.digest(asset)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err(Error::Checksum(format!(
            "checksum mismatch for {}: expected {expected}, got {actual}",
            asset_relative.display()
        )));
    }
    Ok(())
}

fn checksum_entry(contents: &str, asset_relative: &Path, format: ChecksumFormat) -> Result<String> {
    let asset_name = asset_relative
        .file_name()
        .unwrap_or(asset_relative.as_os_str());
    let mut hash_only = Vec::new();
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(hash) = fields.next() else {
            continue;
        };
        if hash.len() != format.hex_length() || hex::decode(hash).is_err() {
            continue;
        }
        let Some(name) = fields.next() else {
            hash_only.push(hash.to_owned());
            continue;
        };
        let name = name.strip_prefix('*').unwrap_or(name);
        let matches =
            Path::new(name) == asset_relative || Path::new(name).file_name() == Some(asset_name);
        if matches {
            return Ok(hash.to_owned());
        }
    }
    if hash_only.len() == 1 {
        return Ok(hash_only.remove(0));
    }
    Err(Error::Checksum(format!(
        "checksum entry not found for {}",
        asset_relative.display()
    )))
}

fn digest_file<D: Digest>(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = D::new();
    let mut buffer = [0_u8; 16 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn create_install_dir(path: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(0o750);
    builder.create(path)?;
    ensure_directory(path)
}

fn ensure_directory(path: &Path) -> Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.file_type().is_dir() {
        return Err(not_a_directory(path));
    }
    Ok(())
}

fn not_a_directory(path: &Path) -> Error {
    Error::InvalidInput(format!(
        "installation destination is not a directory: {}",
        path.display()
    ))
}

fn create_relative_parent(base: &Path, destination: &Path) -> Result<()> {
    let relative = destination.strip_prefix(base).map_err(|_| {
        Error::InvalidInput(format!(
            "destination escapes base: {}",
            destination.display()
        ))
    })?;
    let parent = relative.parent().unwrap_or_else(|| Path::new(""));
    create_relative_dirs(base, parent)
}

fn create_relative_dirs(base: &Path, relative: &Path) -> Result<()> {
    ensure_relative(relative)?;
    let canonical_base = base.canonicalize()?;
    let mut current = base.to_path_buf();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            continue;
        };
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
                    return Err(Error::InvalidInput(format!(
                        "unsafe installation parent: {}",
                        current.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current)?;
            }
            Err(error) => return Err(Error::Io(error)),
        }
        let canonical = current.canonicalize()?;
        if !canonical.starts_with(&canonical_base) {
            return Err(Error::InvalidInput("path escapes base".to_owned()));
        }
    }
    Ok(())
}

/// The user chooses this directory, so it may be a symlink. Components below it may not.
fn create_link_base(plan: &InstallPlan) -> Result<()> {
    std::fs::create_dir_all(&plan.link_base)
        .map_err(|error| Error::Io(error).at(&plan.link_base))?;
    if !std::fs::metadata(&plan.link_base)?.is_dir() {
        return Err(not_a_directory(&plan.link_base));
    }
    Ok(())
}

fn create_link_parent(plan: &InstallPlan) -> Result<()> {
    create_link_base(plan)?;
    create_relative_parent(&plan.link_base, &plan.link_destination)
}

fn ensure_rename_destination(base: &Path, destination: &Path) -> Result<()> {
    let parent = destination.parent().ok_or_else(|| {
        Error::InvalidInput(format!(
            "destination has no parent: {}",
            destination.display()
        ))
    })?;
    let canonical_base = base.canonicalize()?;
    let canonical_parent = parent.canonicalize()?;
    if !canonical_parent.starts_with(&canonical_base) {
        return Err(Error::InvalidInput("path escapes base".to_owned()));
    }
    Ok(())
}

fn validate_default_destination(plan: &InstallPlan, home: &Path) -> Result<()> {
    match std::fs::symlink_metadata(&plan.link_destination) {
        Ok(metadata) if !metadata.file_type().is_symlink() => {
            return Err(Error::InvalidInput(format!(
                "default link {} is not a symlink",
                plan.link_destination.display()
            )));
        }
        Ok(_) => {
            let target = std::fs::read_link(&plan.link_destination)?;
            if !link_is_managed(plan, home, &plan.link_destination, &target)? {
                return Err(Error::InvalidInput(format!(
                    "unmanaged default link: {}",
                    plan.link_destination.display()
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }
    match std::fs::read(&plan.default_file) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error)),
    }
}

fn link_is_managed(plan: &InstallPlan, home: &Path, link: &Path, target: &Path) -> Result<bool> {
    let parent = link.parent().ok_or_else(|| {
        Error::InvalidInput(format!("default link has no parent: {}", link.display()))
    })?;
    let resolved = absolute_normal(&parent.join(target))?;
    if canonical_binary_at_versioned_path(plan, &resolved)? {
        return Ok(true);
    }

    if plan.install_dir.is_dir() {
        for entry in walkdir::WalkDir::new(&plan.install_dir).follow_links(false) {
            let entry = entry.map_err(|error| Error::InvalidInput(error.to_string()))?;
            if !entry.file_type().is_file()
                || !entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "yaml")
            {
                continue;
            }
            let Ok(installed) = crate::definitions::load_installed(entry.path()) else {
                continue;
            };
            let binary = installed.spec.binary.clone();
            let Ok(release) = Release::new(
                &plan.config,
                &installed.metadata.name,
                &installed.spec.version,
            ) else {
                continue;
            };
            let Ok(link) =
                crate::template::render(&release.reference.spec.file.link, &installed.spec)
            else {
                continue;
            };
            if let Ok(base) = expand_home(Path::new(&installed.spec.path), home)
                && let Ok(candidate) =
                    versioned_binary_path(&base, &binary, &link, &installed.spec.version)
                && resolved == absolute_normal(&candidate)?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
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

fn canonical_binary_at_versioned_path(plan: &InstallPlan, resolved: &Path) -> Result<bool> {
    let Some(parent) = plan.binary_destination.parent() else {
        return Ok(false);
    };
    let Ok(effective_link) = plan.link_destination.strip_prefix(&plan.link_base) else {
        return Ok(false);
    };
    let Some(binary_name) = effective_link.file_name().and_then(OsStr::to_str) else {
        return Ok(false);
    };
    let Some(name) = resolved.file_name().and_then(OsStr::to_str) else {
        return Ok(false);
    };
    let prefix = format!("{binary_name}_");
    let Some(version) = name.strip_prefix(&prefix) else {
        return Ok(false);
    };
    if version.is_empty() || version.ends_with(".yaml") {
        return Ok(false);
    }

    let canonical_install = match plan.link_base.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::Io(error)),
    };
    let canonical_parent = match parent.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::Io(error)),
    };
    if !canonical_parent.starts_with(&canonical_install) {
        return Ok(false);
    }
    let expected = canonical_parent.join(name);
    let canonical_target = match resolved.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::Io(error)),
    };
    Ok(canonical_target == expected && canonical_target.is_file())
}

/// The two fallible steps of default activation, replaceable to test their rollback.
#[derive(Clone, Copy)]
struct DefaultIo {
    write_file: fn(&Path, &[u8], u32) -> Result<()>,
    restore_link: fn(&LinkBackup, &Path) -> Result<()>,
}

impl DefaultIo {
    const REAL: Self = Self {
        write_file: atomic_write,
        restore_link: LinkBackup::restore,
    };
}

fn activate_default(plan: &InstallPlan, home: &Path, io: DefaultIo) -> Result<LinkBackup> {
    ensure_link_still_managed(plan, home)?;
    let backup = LinkBackup::capture(&plan.link_destination)?;
    let activated = replace_link(&plan.link_destination, &plan.binary_destination)
        .and_then(|()| (io.write_file)(&plan.default_file, plan.version.as_bytes(), MANIFEST_MODE));
    match activated {
        Ok(()) => Ok(backup),
        Err(error) => Err(finish_link_activation(
            error,
            &backup,
            &plan.link_destination,
            io.restore_link,
        )),
    }
}

fn finish_link_activation(
    operation: Error,
    backup: &LinkBackup,
    link: &Path,
    restore_link: fn(&LinkBackup, &Path) -> Result<()>,
) -> Error {
    match restore_link(backup, link) {
        Ok(()) => match backup.cleanup() {
            Ok(()) => operation,
            Err(cleanup) => Error::Rollback(format!(
                "{operation}; backup cleanup after link rollback also failed: {cleanup}"
            )),
        },
        Err(rollback) => Error::Rollback(format!(
            "default link activation failed: {operation}; link rollback failed: {rollback}; previous link state preserved at {}",
            backup.directory.display()
        )),
    }
}

/// Must end in `cleanup`, after `restore` if the installation failed.
#[must_use]
struct LinkBackup {
    directory: PathBuf,
    previous_link: PathBuf,
    had_previous: bool,
}

impl LinkBackup {
    fn capture(link: &Path) -> Result<Self> {
        let parent = link.parent().ok_or_else(|| {
            Error::InvalidInput(format!("default link has no parent: {}", link.display()))
        })?;
        let directory = tempfile::Builder::new()
            .prefix(".ri-link-backup-")
            .tempdir_in(parent)?
            .keep();
        let previous_link = directory.join("previous-link");
        let captured = (|| match std::fs::symlink_metadata(link) {
            Ok(metadata) if !metadata.file_type().is_symlink() => Err(Error::InvalidInput(
                format!("default link {} is not a symlink", link.display()),
            )),
            Ok(_) => {
                let target = std::fs::read_link(link)?;
                std::os::unix::fs::symlink(target, &previous_link)?;
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::write(directory.join("absent"), b"absent")?;
                Ok(false)
            }
            Err(error) => Err(Error::Io(error)),
        })();
        match captured {
            Ok(had_previous) => Ok(Self {
                directory,
                previous_link,
                had_previous,
            }),
            Err(error) => match cleanup_directories([directory.as_path()], |path| {
                std::fs::remove_dir_all(path)
            }) {
                Ok(()) => Err(error),
                Err(cleanup) => Err(Error::Rollback(format!(
                    "{error}; link backup cleanup also failed: {cleanup}"
                ))),
            },
        }
    }

    fn restore(&self, link: &Path) -> Result<()> {
        if self.had_previous {
            std::fs::rename(&self.previous_link, link)?;
        } else {
            match std::fs::remove_file(link) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(Error::Io(error)),
            }
        }
        Ok(())
    }

    fn cleanup(&self) -> Result<()> {
        self.cleanup_with(|path| std::fs::remove_dir_all(path))
    }

    fn cleanup_with<F>(&self, cleanup: F) -> Result<()>
    where
        F: FnMut(&Path) -> std::io::Result<()>,
    {
        cleanup_directories([self.directory.as_path()], cleanup)
    }
}

fn ensure_link_still_managed(plan: &InstallPlan, home: &Path) -> Result<()> {
    match std::fs::symlink_metadata(&plan.link_destination) {
        Ok(metadata) if !metadata.file_type().is_symlink() => Err(Error::InvalidInput(format!(
            "default link {} is not a symlink",
            plan.link_destination.display()
        ))),
        Ok(_) => {
            let target = std::fs::read_link(&plan.link_destination)?;
            if link_is_managed(plan, home, &plan.link_destination, &target)? {
                Ok(())
            } else {
                Err(Error::InvalidInput(format!(
                    "unmanaged default link: {}",
                    plan.link_destination.display()
                )))
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error)),
    }
}

fn replace_link(link: &Path, target: &Path) -> Result<()> {
    let parent = link.parent().ok_or_else(|| {
        Error::InvalidInput(format!("default link has no parent: {}", link.display()))
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".ri-link-")
        .tempdir_in(parent)?;
    let temporary = staging.path().join("default");
    std::os::unix::fs::symlink(target, &temporary)?;
    std::fs::rename(&temporary, link)?;
    Ok(())
}

/// An activated binary and manifest whose predecessors still exist as backups.
///
/// Must end in `commit` or `fail_and_rollback`. There is no `Drop` rollback, so an early
/// return would leave a half-finished installation. The backup directories are not deleted
/// automatically, so that they survive a failed rollback.
#[must_use]
struct PendingSwap {
    backup_dir: Option<PathBuf>,
    binary_backup_dir: Option<PathBuf>,
    staged_binary: Option<PathBuf>,
    binary_destination: Option<PathBuf>,
    staged_manifest: PathBuf,
    manifest_destination: PathBuf,
    binary_backed_up: bool,
    manifest_backed_up: bool,
    binary_activated: bool,
    manifest_activated: bool,
}

impl PendingSwap {
    fn activate(
        binary_base: &Path,
        staged_binary: &Path,
        binary_destination: &Path,
        manifest_base: &Path,
        staged_manifest: &Path,
        manifest_destination: &Path,
    ) -> Result<Self> {
        Self::activate_at_with_rename(
            binary_base,
            manifest_base,
            staged_binary,
            binary_destination,
            staged_manifest,
            manifest_destination,
            |from, to| std::fs::rename(from, to),
        )
    }

    fn activate_manifest(
        install_dir: &Path,
        staged_manifest: &Path,
        manifest_destination: &Path,
    ) -> Result<Self> {
        Self::activate_manifest_with_rename(
            install_dir,
            staged_manifest,
            manifest_destination,
            |from, to| std::fs::rename(from, to),
        )
    }

    #[cfg(test)]
    fn activate_with_rename<F>(
        install_dir: &Path,
        staged_binary: &Path,
        binary_destination: &Path,
        staged_manifest: &Path,
        manifest_destination: &Path,
        rename: F,
    ) -> Result<Self>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        Self::activate_at_with_rename(
            install_dir,
            install_dir,
            staged_binary,
            binary_destination,
            staged_manifest,
            manifest_destination,
            rename,
        )
    }

    fn activate_at_with_rename<F>(
        binary_base: &Path,
        manifest_base: &Path,
        staged_binary: &Path,
        binary_destination: &Path,
        staged_manifest: &Path,
        manifest_destination: &Path,
        rename: F,
    ) -> Result<Self>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        Self::activate_parts_with_rename(
            binary_base,
            manifest_base,
            Some((staged_binary, binary_destination)),
            staged_manifest,
            manifest_destination,
            rename,
        )
    }

    fn activate_manifest_with_rename<F>(
        install_dir: &Path,
        staged_manifest: &Path,
        manifest_destination: &Path,
        rename: F,
    ) -> Result<Self>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        Self::activate_parts_with_rename(
            install_dir,
            install_dir,
            None,
            staged_manifest,
            manifest_destination,
            rename,
        )
    }

    fn activate_parts_with_rename<F>(
        binary_base: &Path,
        manifest_base: &Path,
        binary: Option<(&Path, &Path)>,
        staged_manifest: &Path,
        manifest_destination: &Path,
        mut rename: F,
    ) -> Result<Self>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let binary_exists = match binary {
            Some((_, destination)) => symlink_exists(destination)?,
            None => false,
        };
        let manifest_exists = symlink_exists(manifest_destination)?;
        let shared_backup_base = binary_base == manifest_base;
        let backup_dir = if manifest_exists || (binary_exists && shared_backup_base) {
            Some(
                tempfile::Builder::new()
                    .prefix(".ri-backup-")
                    .tempdir_in(manifest_base)?
                    .keep(),
            )
        } else {
            None
        };
        let binary_backup_dir = if binary_exists && !shared_backup_base {
            Some(
                tempfile::Builder::new()
                    .prefix(".ri-backup-binary-")
                    .tempdir_in(binary_base)?
                    .keep(),
            )
        } else {
            None
        };
        let mut pending = Self {
            backup_dir,
            binary_backup_dir,
            staged_binary: binary.map(|(staged, _)| staged.to_path_buf()),
            binary_destination: binary.map(|(_, destination)| destination.to_path_buf()),
            staged_manifest: staged_manifest.to_path_buf(),
            manifest_destination: manifest_destination.to_path_buf(),
            binary_backed_up: false,
            manifest_backed_up: false,
            binary_activated: false,
            manifest_activated: false,
        };

        if binary_exists && let Err(error) = pending.backup_binary(&mut rename) {
            return Err(pending.fail_and_rollback_with_rename(Error::Io(error), &mut rename));
        }
        if manifest_exists && let Err(error) = pending.backup_manifest(&mut rename) {
            return Err(pending.fail_and_rollback_with_rename(Error::Io(error), &mut rename));
        }
        if binary.is_some() {
            let activation = match (&pending.staged_binary, &pending.binary_destination) {
                (Some(staged), Some(destination)) => rename(staged, destination),
                _ => Err(std::io::Error::other("binary swap paths are missing")),
            };
            if let Err(error) = activation {
                return Err(pending.fail_and_rollback_with_rename(Error::Io(error), &mut rename));
            }
            pending.binary_activated = true;
        }
        if let Err(error) = rename(&pending.staged_manifest, &pending.manifest_destination) {
            return Err(pending.fail_and_rollback_with_rename(Error::Io(error), &mut rename));
        }
        pending.manifest_activated = true;
        Ok(pending)
    }

    fn backup_binary<F>(&mut self, rename: &mut F) -> std::io::Result<()>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let destination = self
            .binary_destination
            .as_deref()
            .ok_or_else(|| std::io::Error::other("binary destination is missing"))?;
        let backup = self.backup_path("binary")?;
        rename(destination, &backup)?;
        self.binary_backed_up = true;
        Ok(())
    }

    fn backup_manifest<F>(&mut self, rename: &mut F) -> std::io::Result<()>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let backup = self.backup_path("manifest")?;
        rename(&self.manifest_destination, &backup)?;
        self.manifest_backed_up = true;
        Ok(())
    }

    fn backup_path(&self, name: &str) -> std::io::Result<PathBuf> {
        let directory = match name {
            "binary" => self.binary_backup_dir.as_ref().or(self.backup_dir.as_ref()),
            "manifest" => self.backup_dir.as_ref(),
            _ => None,
        };
        directory
            .map(|directory| directory.join(name))
            .ok_or_else(|| std::io::Error::other("backup directory is missing"))
    }

    fn cleanup_backups(&mut self) -> Result<()> {
        self.cleanup_backups_with(&mut |path| std::fs::remove_dir_all(path))
    }

    fn cleanup_backups_with<F>(&mut self, cleanup: &mut F) -> Result<()>
    where
        F: FnMut(&Path) -> std::io::Result<()>,
    {
        let mut directories: Vec<PathBuf> = [&self.backup_dir, &self.binary_backup_dir]
            .into_iter()
            .filter_map(|directory| directory.as_ref())
            .cloned()
            .collect();
        directories.sort();
        directories.dedup();
        cleanup_directories(directories.iter().map(PathBuf::as_path), cleanup)?;
        self.backup_dir = None;
        self.binary_backup_dir = None;
        Ok(())
    }

    fn backup_locations(&self) -> String {
        let mut directories: Vec<String> = [&self.backup_dir, &self.binary_backup_dir]
            .into_iter()
            .filter_map(|directory| directory.as_ref())
            .map(|path| path.display().to_string())
            .collect();
        directories.sort();
        directories.dedup();
        if directories.is_empty() {
            "unknown".to_owned()
        } else {
            directories.join(", ")
        }
    }

    fn commit(self) -> Result<()> {
        self.commit_with_cleanup(|path| std::fs::remove_dir_all(path))
    }

    fn commit_with_cleanup<F>(mut self, mut cleanup: F) -> Result<()>
    where
        F: FnMut(&Path) -> std::io::Result<()>,
    {
        let binary_ready = self.binary_destination.is_none() || self.binary_activated;
        if binary_ready && self.manifest_activated {
            self.cleanup_backups_with(&mut cleanup)?;
        }
        Ok(())
    }

    fn fail_and_rollback(self, error: Error) -> Error {
        let mut rename = |from: &Path, to: &Path| std::fs::rename(from, to);
        self.fail_and_rollback_with_rename(error, &mut rename)
    }

    fn fail_and_rollback_with_rename<F>(mut self, error: Error, rename: &mut F) -> Error
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        match self.rollback_with_rename(rename) {
            Ok(()) => error,
            Err(rollback) => {
                let backup = self.backup_locations();
                Error::Rollback(format!(
                    "installation failed: {error}; rollback failed: {rollback}; previous files preserved at {backup}"
                ))
            }
        }
    }

    fn rollback_with_rename<F>(&mut self, rename: &mut F) -> std::result::Result<(), String>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let mut errors = Vec::new();
        if let Err(error) = self.rollback_manifest(rename) {
            errors.push(format!("manifest: {error}"));
        }
        if let Err(error) = self.rollback_binary(rename) {
            errors.push(format!("binary: {error}"));
        }
        if errors.is_empty() {
            self.cleanup_backups()
                .map_err(|error| format!("backup cleanup after rollback failed: {error}"))?;
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    fn rollback_binary<F>(&mut self, rename: &mut F) -> std::io::Result<()>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        let Some(destination) = self.binary_destination.as_deref() else {
            return Ok(());
        };
        if self.binary_backed_up {
            let backup = self.backup_path("binary")?;
            rename(&backup, destination)?;
            self.binary_backed_up = false;
            self.binary_activated = false;
        } else if self.binary_activated {
            let staged = self
                .staged_binary
                .as_deref()
                .ok_or_else(|| std::io::Error::other("staged binary is missing"))?;
            rename(destination, staged)?;
            self.binary_activated = false;
        }
        Ok(())
    }

    fn rollback_manifest<F>(&mut self, rename: &mut F) -> std::io::Result<()>
    where
        F: FnMut(&Path, &Path) -> std::io::Result<()>,
    {
        if self.manifest_backed_up {
            let backup = self.backup_path("manifest")?;
            rename(&backup, &self.manifest_destination)?;
            self.manifest_backed_up = false;
            self.manifest_activated = false;
        } else if self.manifest_activated {
            rename(&self.manifest_destination, &self.staged_manifest)?;
            self.manifest_activated = false;
        }
        Ok(())
    }
}

fn symlink_exists(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_dir() {
                return Err(Error::InvalidInput(format!(
                    "installation destination is a directory: {}",
                    path.display()
                )));
            }
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::Io(error)),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        ChecksumFormat, DefaultIo, InstallOptions, LinkBackup, PendingSwap, checksum_entry,
        install_with, stage_manifest,
    };
    use crate::config::Config;
    use crate::definitions::Reference;
    use crate::release::Release;

    fn fail_default_file_write(_: &Path, _: &[u8], _: u32) -> crate::Result<()> {
        Err(std::io::Error::other("injected default-file write failure").into())
    }

    struct SwapFixture {
        _temp: tempfile::TempDir,
        install_dir: PathBuf,
        staged_binary: PathBuf,
        binary_destination: PathBuf,
        staged_manifest: PathBuf,
        manifest_destination: PathBuf,
    }

    impl SwapFixture {
        fn new(existing: bool) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let install_dir = temp.path().join("install");
            let staging = temp.path().join("staging");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::create_dir_all(&staging).unwrap();
            let staged_binary = staging.join("binary");
            let binary_destination = install_dir.join("hugo_v1.2.3");
            let staged_manifest = staging.join("manifest.yaml");
            let manifest_destination = install_dir.join("v1.2.3.yaml");
            std::fs::write(&staged_binary, b"new-binary").unwrap();
            std::fs::write(&staged_manifest, b"new-manifest").unwrap();
            if existing {
                std::fs::write(&binary_destination, b"old-binary").unwrap();
                std::fs::write(&manifest_destination, b"old-manifest").unwrap();
            }
            Self {
                _temp: temp,
                install_dir,
                staged_binary,
                binary_destination,
                staged_manifest,
                manifest_destination,
            }
        }

        fn activate_with_failure(&self, fail_call: usize) -> (usize, crate::Result<PendingSwap>) {
            self.activate_with_failures(&[(fail_call, "injected rename failure")])
        }

        fn activate_with_failures(
            &self,
            failures: &[(usize, &'static str)],
        ) -> (usize, crate::Result<PendingSwap>) {
            let mut calls = 0;
            let result = PendingSwap::activate_with_rename(
                &self.install_dir,
                &self.staged_binary,
                &self.binary_destination,
                &self.staged_manifest,
                &self.manifest_destination,
                |from: &Path, to: &Path| {
                    calls += 1;
                    if let Some((_, message)) = failures.iter().find(|(call, _)| *call == calls) {
                        Err(std::io::Error::other(*message))
                    } else {
                        std::fs::rename(from, to)
                    }
                },
            );
            (calls, result)
        }

        fn backup_dirs(&self) -> Vec<PathBuf> {
            std::fs::read_dir(&self.install_dir)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with(".ri-backup-"))
                })
                .collect()
        }

        fn assert_no_backups(&self) {
            let backups = self.backup_dirs();
            assert!(backups.is_empty(), "backups remain: {backups:?}");
        }
    }

    #[tokio::test]
    async fn public_install_reports_persistent_link_backup_on_default_double_fault() {
        let server = httpmock::MockServer::start_async().await;
        server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/v1.2.3/hugo_v1.2.3_linux_amd64");
                then.status(200).body(b"new-binary".as_slice());
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let bin = home.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let config = Config::defaults(&home);
        std::fs::create_dir_all(&config.references.dir).unwrap();
        let mut reference: Reference =
            serde_yaml::from_str(include_str!("../tests/fixtures/reference.yaml")).unwrap();
        reference.spec.file.url = format!("{}/{{{{ .Version }}}}", server.base_url());
        reference.spec.file.src = "hugo_{{ .Version }}_{{ .Os }}_{{ .Arch }}".to_owned();
        reference.spec.checksum.check = false;
        std::fs::write(
            config.references.dir.join("hugo.yaml"),
            serde_yaml::to_string(&reference).unwrap(),
        )
        .unwrap();

        let old_version = "v0.9.0";
        let old_release = Release::new(&config, "hugo", old_version).unwrap();
        std::fs::create_dir_all(&old_release.paths.install_dir).unwrap();
        let old_binary = bin.join(format!("hugo_{old_version}"));
        std::fs::write(&old_binary, b"old-binary").unwrap();
        let mut old_installed = old_release.installed.clone();
        old_installed.spec.os = "linux".to_owned();
        old_installed.spec.arch = "amd64".to_owned();
        old_installed.spec.path = bin.to_string_lossy().into_owned();
        old_installed.spec.binary = "hugo".to_owned();
        old_installed.spec.default = true;
        std::fs::write(
            &old_release.paths.version_file,
            serde_yaml::to_string(&old_installed).unwrap(),
        )
        .unwrap();
        std::fs::write(&old_release.paths.default_file, old_version).unwrap();
        let link = bin.join("hugo");
        std::os::unix::fs::symlink(&old_binary, &link).unwrap();

        let mut release = Release::new(&config, "hugo", "v1.2.3").unwrap();
        let new_binary = bin.join("hugo_v1.2.3");
        let options = InstallOptions {
            os: "linux".to_owned(),
            arch: "amd64".to_owned(),
            path: bin.clone(),
            default: true,
            force: false,
        };
        let faults = DefaultIo {
            write_file: fail_default_file_write,
            restore_link: |_, _| {
                Err(std::io::Error::other("injected link restoration failure").into())
            },
        };
        let result = install_with(&mut release, &options, &home, async |_| Ok(()), faults).await;

        let error = match result {
            Ok(_) => panic!("default-link double fault unexpectedly succeeded"),
            Err(error) => error,
        };
        let message = error.to_string();
        assert!(
            message.contains("injected default-file write failure"),
            "{message}"
        );
        assert!(
            message.contains("injected link restoration failure"),
            "{message}"
        );
        let backups: Vec<_> = std::fs::read_dir(&bin)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".ri-link-backup-"))
            })
            .collect();
        assert_eq!(backups.len(), 1, "previous link state was not persisted");
        assert!(
            message.contains(&backups[0].display().to_string()),
            "error did not report link backup location: {message}"
        );
        assert_eq!(
            std::fs::read_link(backups[0].join("previous-link")).unwrap(),
            old_binary
        );
        assert_eq!(std::fs::read_link(link).unwrap(), new_binary);
        assert!(!new_binary.exists(), "outer binary rollback did not run");
        assert!(
            !release.paths.version_file.exists(),
            "outer manifest rollback did not run"
        );
        assert_eq!(std::fs::read(old_binary).unwrap(), b"old-binary");
        assert_eq!(
            std::fs::read_to_string(&release.paths.default_file).unwrap(),
            old_version
        );
    }

    #[test]
    fn default_activation_failure_rolls_back_manifest_only_activation() {
        let fixture = SwapFixture::new(true);
        let pending = match PendingSwap::activate_manifest_with_rename(
            &fixture.install_dir,
            &fixture.staged_manifest,
            &fixture.manifest_destination,
            |from: &Path, to: &Path| std::fs::rename(from, to),
        ) {
            Ok(pending) => pending,
            Err(error) => panic!("manifest activation failed: {error}"),
        };

        let error = pending.fail_and_rollback(crate::Error::InvalidInput(
            "injected default activation failure".to_owned(),
        ));

        assert!(
            error
                .to_string()
                .contains("injected default activation failure")
        );
        assert_eq!(
            std::fs::read(&fixture.manifest_destination).unwrap(),
            b"old-manifest"
        );
        assert_eq!(
            std::fs::read(&fixture.binary_destination).unwrap(),
            b"old-binary"
        );
        fixture.assert_no_backups();
    }

    #[test]
    fn activation_and_rollback_double_fault_preserves_backup_and_reports_errors() {
        let fixture = SwapFixture::new(true);

        let (calls, result) = fixture.activate_with_failures(&[
            (4, "injected activation failure"),
            (5, "injected rollback failure"),
        ]);
        let error = match result {
            Ok(_) => panic!("double fault unexpectedly succeeded"),
            Err(error) => error,
        };
        let message = error.to_string();

        assert!(message.contains("injected activation failure"), "{message}");
        assert!(message.contains("injected rollback failure"), "{message}");
        assert_eq!(
            calls, 6,
            "activation and rollback both used the injected rename"
        );
        assert_eq!(
            std::fs::read(&fixture.binary_destination).unwrap(),
            b"old-binary"
        );
        assert!(!fixture.manifest_destination.exists());
        let backups = fixture.backup_dirs();
        assert_eq!(backups.len(), 1, "the previous manifest must survive");
        assert!(
            message.contains(&backups[0].display().to_string()),
            "error did not contain backup location: {message}"
        );
        assert_eq!(
            std::fs::read(backups[0].join("manifest")).unwrap(),
            b"old-manifest"
        );
    }

    #[test]
    fn binary_rename_failure_restores_both_previous_files() {
        let fixture = SwapFixture::new(true);

        let (calls, result) = fixture.activate_with_failure(3);

        assert!(result.is_err());
        assert_eq!(
            calls, 5,
            "two backups, failed binary activation, and two rollbacks"
        );
        assert_eq!(
            std::fs::read(&fixture.binary_destination).unwrap(),
            b"old-binary"
        );
        assert_eq!(
            std::fs::read(&fixture.manifest_destination).unwrap(),
            b"old-manifest"
        );
        assert_eq!(
            std::fs::read(&fixture.staged_binary).unwrap(),
            b"new-binary"
        );
        assert_eq!(
            std::fs::read(&fixture.staged_manifest).unwrap(),
            b"new-manifest"
        );
        fixture.assert_no_backups();
    }

    #[test]
    fn manifest_rename_failure_restores_both_previous_files() {
        let fixture = SwapFixture::new(true);

        let (calls, result) = fixture.activate_with_failure(4);

        assert!(result.is_err());
        assert_eq!(
            calls, 6,
            "two backups, two activation attempts, and two rollbacks"
        );
        assert_eq!(
            std::fs::read(&fixture.binary_destination).unwrap(),
            b"old-binary"
        );
        assert_eq!(
            std::fs::read(&fixture.manifest_destination).unwrap(),
            b"old-manifest"
        );
        fixture.assert_no_backups();
    }

    #[test]
    fn manifest_rename_failure_removes_new_files_when_no_previous_install_exists() {
        let fixture = SwapFixture::new(false);

        let (calls, result) = fixture.activate_with_failure(2);

        assert!(result.is_err());
        assert_eq!(
            calls, 3,
            "binary activation, failed manifest activation, and binary rollback"
        );
        assert!(!fixture.binary_destination.exists());
        assert!(!fixture.manifest_destination.exists());
        assert_eq!(
            std::fs::read(&fixture.staged_binary).unwrap(),
            b"new-binary"
        );
        assert_eq!(
            std::fs::read(&fixture.staged_manifest).unwrap(),
            b"new-manifest"
        );
        fixture.assert_no_backups();
    }

    #[test]
    fn commit_cleanup_failure_is_reported_without_rolling_back() {
        let fixture = SwapFixture::new(true);
        let pending = PendingSwap::activate_with_rename(
            &fixture.install_dir,
            &fixture.staged_binary,
            &fixture.binary_destination,
            &fixture.staged_manifest,
            &fixture.manifest_destination,
            |from: &Path, to: &Path| std::fs::rename(from, to),
        )
        .unwrap();
        let backups = fixture.backup_dirs();
        assert_eq!(backups.len(), 1);

        let error = pending
            .commit_with_cleanup(|_| Err(std::io::Error::other("injected commit cleanup failure")))
            .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("injected commit cleanup failure")
        );
        assert!(
            error
                .to_string()
                .contains(&backups[0].display().to_string())
        );
        assert_eq!(
            std::fs::read(&fixture.binary_destination).unwrap(),
            b"new-binary"
        );
        assert_eq!(
            std::fs::read(&fixture.manifest_destination).unwrap(),
            b"new-manifest"
        );
        assert_eq!(
            std::fs::read(backups[0].join("binary")).unwrap(),
            b"old-binary"
        );
        assert_eq!(
            std::fs::read(backups[0].join("manifest")).unwrap(),
            b"old-manifest"
        );
    }

    #[test]
    fn link_backup_cleanup_failure_preserves_and_reports_the_backup() {
        let temp = tempfile::tempdir().unwrap();
        let link = temp.path().join("hugo");
        let backup = LinkBackup::capture(&link).unwrap();

        let error = backup
            .cleanup_with(|_| Err(std::io::Error::other("injected link cleanup failure")))
            .unwrap_err();

        assert!(error.to_string().contains("injected link cleanup failure"));
        assert!(
            error
                .to_string()
                .contains(&backup.directory.display().to_string())
        );
        assert!(backup.directory.is_dir());
        assert!(backup.directory.join("absent").is_file());
    }

    #[test]
    fn separate_binary_and_manifest_roots_roll_back_independently() {
        let fixture = SwapFixture::new(true);
        let binary_base = fixture.install_dir.parent().unwrap().join("binary");
        let staged_binary = binary_base.join("staging/binary");
        let binary_destination = binary_base.join("hugo_v1.2.3");
        std::fs::create_dir_all(staged_binary.parent().unwrap()).unwrap();
        std::fs::write(&staged_binary, b"new-binary").unwrap();
        std::fs::write(&binary_destination, b"old-binary").unwrap();
        let mut calls = 0;

        let result = PendingSwap::activate_at_with_rename(
            &binary_base,
            &fixture.install_dir,
            &staged_binary,
            &binary_destination,
            &fixture.staged_manifest,
            &fixture.manifest_destination,
            |from: &Path, to: &Path| {
                calls += 1;
                if calls == 4 {
                    Err(std::io::Error::other(
                        "injected manifest activation failure",
                    ))
                } else {
                    std::fs::rename(from, to)
                }
            },
        );

        assert!(result.is_err());
        assert_eq!(calls, 6);
        assert_eq!(std::fs::read(&binary_destination).unwrap(), b"old-binary");
        assert_eq!(
            std::fs::read(&fixture.manifest_destination).unwrap(),
            b"old-manifest"
        );
        for base in [&binary_base, &fixture.install_dir] {
            let backups: Vec<_> = std::fs::read_dir(base)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .filter(|name| name.to_string_lossy().starts_with(".ri-backup"))
                .collect();
            assert!(
                backups.is_empty(),
                "backups remain in {base:?}: {backups:?}"
            );
        }
    }

    /// Activation renames this file into the state directory, which can be on another
    /// filesystem than the install path.
    #[test]
    fn manifests_are_staged_in_the_state_directory() {
        let temp = tempfile::tempdir().unwrap();

        let (_guard, staged) = stage_manifest(temp.path(), b"manifest").unwrap();

        assert!(staged.starts_with(temp.path()));
        assert_eq!(std::fs::read(staged).unwrap(), b"manifest");
    }

    #[test]
    fn checksum_entries_are_selected_by_filename() {
        let format = ChecksumFormat::Sha256;
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        let asset = Path::new("dir/tool.tar.gz");
        for (contents, expected) in [
            (format!("{a}  other\n{b}  tool.tar.gz\n"), Some(&b)),
            (format!("{a}  other\n{b} *tool.tar.gz\n"), Some(&b)),
            (format!("{a}  other\n{b}  ./dist/tool.tar.gz\n"), Some(&b)),
            (format!("# comment\n\n{b}\n"), Some(&b)),
            (format!("{a}  other\n"), None),
            (format!("{a}\n{b}\n"), None),
            ("not-a-hash  tool.tar.gz\n".to_owned(), None),
            (format!("{}  tool.tar.gz\n", "a".repeat(128)), None),
            (String::new(), None),
        ] {
            let selected = checksum_entry(&contents, asset, format).ok();
            assert_eq!(selected.as_ref(), expected, "for {contents:?}");
        }
    }

    #[test]
    fn checksum_formats_compute_known_digests() {
        let temp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(temp.path(), b"abc").unwrap();
        for (format, prefix) in [("SHA256", "ba7816bf"), ("sha512", "ddaf35a1")] {
            let format = ChecksumFormat::parse(format).unwrap();
            let digest = format.digest(temp.path()).unwrap();
            assert!(digest.starts_with(prefix), "{digest}");
            assert_eq!(digest.len(), format.hex_length());
        }
        assert!(ChecksumFormat::parse("md5").is_err());
    }

    /// Installs `v2` over a default `v1`, failing only the write of the `default` file.
    async fn assert_failed_default_activation_is_undone(reuse: bool, previous_link: bool) {
        let server = httpmock::MockServer::start_async().await;
        server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET);
                then.status(200).body("binary");
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let bin = home.join("bin");
        let config = Config::defaults(&home);
        std::fs::create_dir_all(&config.references.dir).unwrap();
        let mut reference: Reference =
            serde_yaml::from_str(include_str!("../tests/fixtures/reference.yaml")).unwrap();
        reference.spec.file.url = server.base_url();
        reference.spec.checksum.check = false;
        std::fs::write(
            config.references.dir.join("hugo.yaml"),
            serde_yaml::to_string(&reference).unwrap(),
        )
        .unwrap();
        let mut options = InstallOptions {
            os: "linux".to_owned(),
            arch: "amd64".to_owned(),
            path: bin.clone(),
            default: false,
            force: false,
        };
        let mut v1 = Release::new(&config, "hugo", "v1").unwrap();
        super::install(&mut v1, &options, &home).await.unwrap();
        let mut v2 = Release::new(&config, "hugo", "v2").unwrap();
        if reuse {
            super::install(&mut v2, &options, &home).await.unwrap();
        }
        let link = bin.join("hugo");
        if !previous_link {
            std::fs::remove_file(&link).unwrap();
        }
        let manifest = std::fs::read(&v2.paths.version_file).ok();

        options.default = true;
        let faults = DefaultIo {
            write_file: fail_default_file_write,
            ..DefaultIo::REAL
        };
        let result = install_with(&mut v2, &options, &home, async |_| Ok(()), faults).await;

        assert!(result.is_err());
        assert_eq!(std::fs::read(&v2.paths.version_file).ok(), manifest);
        assert_eq!(bin.join("hugo_v2").exists(), reuse);
        assert_eq!(
            std::fs::read_link(&link).ok(),
            previous_link.then(|| bin.join("hugo_v1"))
        );
        assert_eq!(v1.default_version().unwrap().as_deref(), Some("v1"));
        for directory in [&bin, &v2.paths.install_dir] {
            for entry in std::fs::read_dir(directory).unwrap() {
                let name = entry.unwrap().file_name();
                assert!(!name.to_string_lossy().starts_with(".ri-"), "{name:?}");
            }
        }
    }

    #[tokio::test]
    async fn failed_default_activation_restores_the_previous_state() {
        for reuse in [false, true] {
            for previous_link in [false, true] {
                assert_failed_default_activation_is_undone(reuse, previous_link).await;
            }
        }
    }
}
