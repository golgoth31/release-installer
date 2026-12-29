use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256, Sha512};

use crate::definitions::InstalledRelease;
use crate::fsutil::{
    absolute_normal, atomic_write, cleanup_directories, ensure_absolute, ensure_parent_within,
    ensure_relative, existing_metadata, expand_home, remove_tree, rename,
};
use crate::release::{Release, ReleasePaths, default_link_path, versioned_binary_path};
use crate::{Error, Result, archive, network, output::Progress, template};

const MANIFEST_MODE: u32 = 0o600;

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub os: String,
    pub arch: String,
    pub path: PathBuf,
    pub default: bool,
    pub force: bool,
}

/// Steps of an installation, as they happen. An error from the handler aborts the installation
/// and rolls back what is not committed.
pub(crate) enum InstallEvent<'a> {
    /// Before the installation is changed.
    Start(&'a InstallReport),
    /// The files are active but not committed, so a later failure still rolls them back. Not sent
    /// when an installed version is reused.
    FileSaved(&'a InstallReport),
    /// Before the default link is created.
    LinkingDefault(&'a InstallReport),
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
pub(crate) async fn install_checked_with_progress(
    release: &mut Release,
    options: &InstallOptions,
    home: &Path,
    progress: Option<&Progress>,
    check: impl AsyncFnOnce(&Path) -> Result<()>,
) -> Result<()> {
    install_with(
        release,
        options,
        home,
        check,
        DefaultIo::REAL,
        progress,
        |_| Ok(()),
    )
    .await
    .map(|_| ())
}

pub(crate) async fn install_with_report(
    release: &mut Release,
    options: &InstallOptions,
    home: &Path,
) -> Result<InstallReport> {
    install_with_report_with_progress(release, options, home, None, |_| Ok(())).await
}

pub(crate) async fn install_with_report_with_progress(
    release: &mut Release,
    options: &InstallOptions,
    home: &Path,
    progress: Option<&Progress>,
    on_event: impl FnMut(InstallEvent<'_>) -> Result<()>,
) -> Result<InstallReport> {
    install_with(
        release,
        options,
        home,
        async |_| Ok(()),
        DefaultIo::REAL,
        progress,
        on_event,
    )
    .await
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
    progress: Option<&Progress>,
    mut on_event: impl FnMut(InstallEvent<'_>) -> Result<()>,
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
        let report = InstallReport::new(&plan, &installed, true, default_activated);
        on_event(InstallEvent::Start(&report))?;
        release.installed =
            reuse_existing(&plan, installed, home, default_io, &report, &mut on_event)?;
        return Ok(report);
    }

    let report = InstallReport::new(&plan, &plan.installed, false, default_activated);
    on_event(InstallEvent::Start(&report))?;
    create_link_base(&plan)?;
    create_relative_parent(&plan.link_base, &plan.binary_destination)?;
    if default_activated {
        create_link_parent(&plan)?;
    }

    let staging = tempfile::Builder::new()
        .prefix(".ri-install-")
        .tempdir_in(&plan.link_base)?;
    let client = network::client()?;

    let asset = staging.path().join("asset").join(&plan.asset_relative);
    if let Some(checksum) = &plan.checksum {
        let file = staging.path().join("checksum").join(&checksum.relative);
        // The checksum can be done before the asset has a response; keep them on one bar.
        let _bar = progress.and_then(Progress::batch);
        tokio::try_join!(
            network::download_with_progress(&client, &plan.asset_url, &asset, progress),
            network::download_with_progress(&client, &checksum.url, &file, progress),
        )?;
        verify_checksum(&asset, &file, &plan.asset_relative, checksum.format)?;
    } else {
        network::download_with_progress(&client, &plan.asset_url, &asset, progress).await?;
    }

    let staged_binary = staging.path().join("binary");
    stage_binary(&plan, &asset, &staged_binary)?;
    check(&staged_binary).await?;

    create_install_dir(&plan.paths.install_dir)?;
    create_relative_parent(&plan.paths.install_dir, &plan.paths.version_file)?;
    let (_manifest_staging, staged_manifest) =
        stage_manifest(&plan.paths.install_dir, &plan.manifest_bytes)?;
    ensure_parent_within(&plan.link_base, &plan.binary_destination)?;
    ensure_parent_within(&plan.paths.install_dir, &plan.paths.version_file)?;
    log::debug!(
        "activating {} and {}",
        plan.binary_destination.display(),
        plan.paths.version_file.display()
    );
    let pending = PendingSwap::activate(
        &[
            SwapFile {
                label: "binary",
                base: &plan.link_base,
                staged: &staged_binary,
                destination: &plan.binary_destination,
            },
            manifest_swap(&plan, &staged_manifest),
        ],
        rename,
    )?;

    if let Err(error) = on_event(InstallEvent::FileSaved(&report)) {
        return Err(pending.fail_and_rollback(error));
    }

    let link_backup = if default_activated {
        if let Err(error) = on_event(InstallEvent::LinkingDefault(&report)) {
            return Err(pending.fail_and_rollback(error));
        }
        match activate_default(&plan, home, default_io) {
            Ok(backup) => Some(backup),
            Err(error) => return Err(pending.fail_and_rollback(error)),
        }
    } else {
        None
    };

    commit_install(pending, link_backup)?;
    release.installed = plan.installed;
    Ok(report)
}

fn preflight_existing(plan: &InstallPlan, force: bool) -> Result<Option<InstalledRelease>> {
    let binary = existing_metadata(&plan.binary_destination)?;
    let manifest = existing_metadata(&plan.paths.version_file)?;
    if force || (binary.is_none() && manifest.is_none()) {
        return Ok(None);
    }

    let (Some(binary), Some(manifest)) = (binary, manifest) else {
        return Err(Error::InvalidInput(format!(
            "incomplete existing installation at {} and {}; use --force to replace partial state",
            plan.binary_destination.display(),
            plan.paths.version_file.display()
        )));
    };
    if !binary.file_type().is_file() || !manifest.file_type().is_file() {
        return Err(Error::InvalidInput(format!(
            "existing binary and manifest must both be regular files, not symlinks: {} and {}; use --force to replace them",
            plan.binary_destination.display(),
            plan.paths.version_file.display()
        )));
    }

    let installed = crate::definitions::load_installed(&plan.paths.version_file)?;
    validate_reuse_manifest(plan, &installed)?;
    Ok(Some(installed))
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
            plan.paths.version_file.display()
        )));
    }
    Ok(())
}

fn reuse_existing(
    plan: &InstallPlan,
    mut installed: InstalledRelease,
    home: &Path,
    default_io: DefaultIo,
    report: &InstallReport,
    mut on_event: impl FnMut(InstallEvent<'_>) -> Result<()>,
) -> Result<InstalledRelease> {
    if !plan.default_requested {
        return Ok(installed);
    }

    if installed.spec.default {
        create_link_parent(plan)?;
        on_event(InstallEvent::LinkingDefault(report))?;
        let backup = activate_default(plan, home, default_io)?;
        backup.cleanup().map_err(Error::committed)?;
        return Ok(installed);
    }

    installed.spec.default = true;
    installed.validate()?;
    let manifest_bytes =
        crate::go_yaml::to_string(&installed, crate::go_yaml::Style::V2)?.into_bytes();
    create_link_parent(plan)?;
    let (_staging, staged_manifest) = stage_manifest(&plan.paths.install_dir, &manifest_bytes)?;
    ensure_parent_within(&plan.paths.install_dir, &plan.paths.version_file)?;
    let pending = PendingSwap::activate(&[manifest_swap(plan, &staged_manifest)], rename)?;
    if let Err(error) = on_event(InstallEvent::LinkingDefault(report)) {
        return Err(pending.fail_and_rollback(error));
    }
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

fn manifest_swap<'a>(plan: &'a InstallPlan, staged: &'a Path) -> SwapFile<'a> {
    SwapFile {
        label: "manifest",
        base: &plan.paths.install_dir,
        staged,
        destination: &plan.paths.version_file,
    }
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
            Err(error) => return Err(error.committed()),
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Error::Cleanup { failures }.committed())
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
    paths: ReleasePaths,
    default_requested: bool,
    installed: InstalledRelease,
    manifest_bytes: Vec<u8>,
    asset_url: String,
    asset_relative: PathBuf,
    checksum: Option<ChecksumPlan>,
    mode: InstallMode,
    binary_path: PathBuf,
    binary_destination: PathBuf,
    link_base: PathBuf,
    link_destination: PathBuf,
    /// Unrendered, because links of other installed versions are compared too.
    link_template: String,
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
        ensure_absolute(&link_base)?;
        installed.spec.path = link_base.to_string_lossy().into_owned();
        let default_missing = existing_metadata(&release.paths.default_file)?.is_none();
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
        installed.spec.binary = binary_name;
        installed.validate()?;

        let spec = &installed.spec;
        let binary_destination =
            versioned_binary_path(&link_base, &spec.binary, &link, &spec.version)?;
        let link_destination = default_link_path(&link_base, &spec.binary, &link)?;
        let manifest_bytes =
            crate::go_yaml::to_string(&installed, crate::go_yaml::Style::V2)?.into_bytes();

        Ok(Self {
            paths: release.paths.clone(),
            default_requested: options.default,
            installed,
            manifest_bytes,
            asset_url,
            asset_relative,
            checksum,
            mode,
            binary_path,
            binary_destination,
            link_base,
            link_destination,
            link_template: release.reference.spec.file.link.clone(),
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

/// Moves the downloaded binary, or the one inside the downloaded archive, to `destination`.
fn stage_binary(plan: &InstallPlan, asset: &Path, destination: &Path) -> Result<()> {
    let binary = Path::new(&plan.installed.spec.binary);
    match plan.mode {
        InstallMode::File => {
            let permissions = std::fs::Permissions::from_mode(archive::BINARY_MODE);
            std::fs::set_permissions(asset, permissions)?;
            std::fs::rename(asset, destination)?;
            Ok(())
        }
        InstallMode::Archive => {
            archive::extract_archive(asset, plan.binary_path.join(binary), destination)
        }
        InstallMode::Pkg => {
            let basename = binary
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(|| Error::InvalidInput("binary name is not UTF-8".to_owned()))?;
            archive::extract_pkg_file(asset, basename, destination)
        }
    }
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
                if !metadata.is_dir() {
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

fn validate_default_destination(plan: &InstallPlan, home: &Path) -> Result<()> {
    ensure_link_managed(plan, home)?;
    match std::fs::read(&plan.paths.default_file) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error).at(&plan.paths.default_file)),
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

    for version in plan.paths.list_versions()? {
        let manifest = plan.paths.install_dir.join(format!("{version}.yaml"));
        let Ok(installed) = crate::definitions::load_installed(&manifest) else {
            continue;
        };
        let spec = &installed.spec;
        let Ok(link) = template::render(&plan.link_template, spec) else {
            continue;
        };
        if let Ok(base) = expand_home(Path::new(&spec.path), home)
            && let Ok(candidate) = versioned_binary_path(&base, &spec.binary, &link, &spec.version)
            && resolved == absolute_normal(&candidate)?
        {
            return Ok(true);
        }
    }
    Ok(false)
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
    // Checked again here, because the download gave the link time to change.
    ensure_link_managed(plan, home)?;
    let backup = LinkBackup::capture(&plan.link_destination)?;
    let activated = replace_link(&plan.link_destination, &plan.binary_destination).and_then(|()| {
        (io.write_file)(
            &plan.paths.default_file,
            plan.installed.spec.version.as_bytes(),
            MANIFEST_MODE,
        )
    });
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
        let captured = (|| match existing_metadata(link)? {
            Some(metadata) if !metadata.is_symlink() => Err(Error::InvalidInput(format!(
                "default link {} is not a symlink",
                link.display()
            ))),
            Some(_) => {
                std::os::unix::fs::symlink(std::fs::read_link(link)?, &previous_link)?;
                Ok(true)
            }
            None => {
                std::fs::write(directory.join("absent"), b"absent")?;
                Ok(false)
            }
        })();
        match captured {
            Ok(had_previous) => Ok(Self {
                directory,
                previous_link,
                had_previous,
            }),
            Err(error) => match cleanup_directories([directory.as_path()], remove_tree) {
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
        self.cleanup_with(remove_tree)
    }

    fn cleanup_with<F>(&self, cleanup: F) -> Result<()>
    where
        F: FnMut(&Path) -> std::io::Result<()>,
    {
        cleanup_directories([self.directory.as_path()], cleanup)
    }
}

fn ensure_link_managed(plan: &InstallPlan, home: &Path) -> Result<()> {
    let link = &plan.link_destination;
    let Some(metadata) = existing_metadata(link)? else {
        return Ok(());
    };
    if !metadata.is_symlink() {
        return Err(Error::InvalidInput(format!(
            "default link {} is not a symlink",
            link.display()
        )));
    }
    if !link_is_managed(plan, home, link, &std::fs::read_link(link)?)? {
        return Err(Error::InvalidInput(format!(
            "unmanaged default link: {}",
            link.display()
        )));
    }
    Ok(())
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

/// A staged file, its destination, and the directory that contains the destination.
#[derive(Clone, Copy)]
struct SwapFile<'a> {
    label: &'static str,
    base: &'a Path,
    staged: &'a Path,
    destination: &'a Path,
}

struct Undo {
    label: &'static str,
    from: PathBuf,
    to: PathBuf,
}

/// Activated files whose predecessors still exist as backups.
///
/// Must end in `commit` or `fail_and_rollback`. There is no `Drop` rollback, so an early
/// return would leave a half-finished installation. The backup directories are not deleted
/// automatically, so that they survive a failed rollback.
#[must_use]
#[derive(Default)]
struct PendingSwap {
    /// The renames that restore the previous state, to be run in reverse.
    undo: Vec<Undo>,
    backup_dirs: Vec<PathBuf>,
}

impl PendingSwap {
    /// Backs up every existing destination, then activates the files in order.
    fn activate(
        files: &[SwapFile],
        mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<Self> {
        let mut pending = Self::default();
        match pending.swap(files, &mut rename) {
            Ok(()) => Ok(pending),
            Err(error) => Err(pending.fail_and_rollback_with(error, rename)),
        }
    }

    fn swap(
        &mut self,
        files: &[SwapFile],
        rename: &mut impl FnMut(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<()> {
        let mut backups = Vec::new();
        for file in files {
            backups.push(if symlink_exists(file.destination)? {
                Some(self.backup_dir(file.base)?.join(file.label))
            } else {
                None
            });
        }
        for (file, backup) in files.iter().zip(&backups) {
            if let Some(backup) = backup {
                rename(file.destination, backup)?;
                self.undo_with(file, backup, file.destination);
            }
        }
        for (file, backup) in files.iter().zip(&backups) {
            rename(file.staged, file.destination)?;
            // Restoring a backup already replaces the activated file.
            if backup.is_none() {
                self.undo_with(file, file.destination, file.staged);
            }
        }
        Ok(())
    }

    /// Backups stay on the filesystem of their destination, with one directory per base.
    fn backup_dir(&mut self, base: &Path) -> Result<PathBuf> {
        if let Some(existing) = self
            .backup_dirs
            .iter()
            .find(|directory| directory.parent() == Some(base))
        {
            return Ok(existing.clone());
        }
        let directory = tempfile::Builder::new()
            .prefix(".ri-backup-")
            .tempdir_in(base)?
            .keep();
        self.backup_dirs.push(directory.clone());
        Ok(directory)
    }

    fn undo_with(&mut self, file: &SwapFile, from: &Path, to: &Path) {
        self.undo.push(Undo {
            label: file.label,
            from: from.to_path_buf(),
            to: to.to_path_buf(),
        });
    }

    fn commit(self) -> Result<()> {
        self.commit_with_cleanup(remove_tree)
    }

    fn commit_with_cleanup(self, cleanup: impl FnMut(&Path) -> std::io::Result<()>) -> Result<()> {
        cleanup_directories(self.backup_dirs.iter().map(PathBuf::as_path), cleanup)
    }

    fn fail_and_rollback(self, error: Error) -> Error {
        self.fail_and_rollback_with(error, rename)
    }

    fn fail_and_rollback_with(
        self,
        error: Error,
        mut rename: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    ) -> Error {
        let mut failures = Vec::new();
        for undo in self.undo.iter().rev() {
            if let Err(failure) = rename(&undo.from, &undo.to) {
                failures.push(format!("{}: {failure}", undo.label));
            }
        }
        // Backups are only disposable once every one of them is restored.
        if failures.is_empty() {
            let directories = self.backup_dirs.iter().map(PathBuf::as_path);
            match cleanup_directories(directories, remove_tree) {
                Ok(()) => return error,
                Err(cleanup) => failures.push(cleanup.to_string()),
            }
        }
        let backups: Vec<_> = self
            .backup_dirs
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        Error::Rollback(format!(
            "installation failed: {error}; rollback failed: {}; previous files preserved at {}",
            failures.join("; "),
            backups.join(", ")
        ))
    }
}

fn symlink_exists(path: &Path) -> Result<bool> {
    let metadata = existing_metadata(path)?;
    if metadata.as_ref().is_some_and(std::fs::Metadata::is_dir) {
        return Err(Error::InvalidInput(format!(
            "installation destination is a directory: {}",
            path.display()
        )));
    }
    Ok(metadata.is_some())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        ChecksumFormat, DefaultIo, InstallEvent, InstallOptions, LinkBackup, PendingSwap, SwapFile,
        checksum_entry, install_with, stage_manifest,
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

        fn files(&self) -> [SwapFile<'_>; 2] {
            [
                SwapFile {
                    label: "binary",
                    base: &self.install_dir,
                    staged: &self.staged_binary,
                    destination: &self.binary_destination,
                },
                SwapFile {
                    label: "manifest",
                    base: &self.install_dir,
                    staged: &self.staged_manifest,
                    destination: &self.manifest_destination,
                },
            ]
        }

        fn activate_with_failure(&self, fail_call: usize) -> (usize, crate::Result<PendingSwap>) {
            self.activate_with_failures(&[(fail_call, "injected rename failure")])
        }

        fn activate_with_failures(
            &self,
            failures: &[(usize, &'static str)],
        ) -> (usize, crate::Result<PendingSwap>) {
            let mut calls = 0;
            let result = PendingSwap::activate(&self.files(), |from: &Path, to: &Path| {
                calls += 1;
                if let Some((_, message)) = failures.iter().find(|(call, _)| *call == calls) {
                    Err(std::io::Error::other(*message))
                } else {
                    std::fs::rename(from, to)
                }
            });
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
        let result = install_with(
            &mut release,
            &options,
            &home,
            async |_| Ok(()),
            faults,
            None,
            |_| Ok(()),
        )
        .await;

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
        let pending = PendingSwap::activate(&fixture.files()[1..], crate::fsutil::rename).unwrap();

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
        let pending = PendingSwap::activate(&fixture.files(), crate::fsutil::rename).unwrap();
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

        let [mut binary, manifest] = fixture.files();
        binary.base = &binary_base;
        binary.staged = &staged_binary;
        binary.destination = &binary_destination;
        let result = PendingSwap::activate(&[binary, manifest], |from: &Path, to: &Path| {
            calls += 1;
            if calls == 4 {
                Err(std::io::Error::other(
                    "injected manifest activation failure",
                ))
            } else {
                std::fs::rename(from, to)
            }
        });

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
    async fn assert_failed_default_activation_is_undone(
        reuse: bool,
        previous_link: bool,
        failing_event: Option<FailingEvent>,
    ) {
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
        let faults = match failing_event {
            Some(_) => DefaultIo::REAL,
            None => DefaultIo {
                write_file: fail_default_file_write,
                ..DefaultIo::REAL
            },
        };
        let result = install_with(
            &mut v2,
            &options,
            &home,
            async |_| Ok(()),
            faults,
            None,
            |event| match failing_event {
                Some(fails) if fails(&event) => {
                    Err(std::io::Error::other("injected output failure").into())
                }
                _ => Ok(()),
            },
        )
        .await;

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
                assert_failed_default_activation_is_undone(reuse, previous_link, None).await;
            }
        }
    }

    type FailingEvent = fn(&InstallEvent<'_>) -> bool;

    #[tokio::test]
    async fn failed_event_output_restores_the_previous_state() {
        let cases: [(bool, FailingEvent); 3] = [
            (false, |event| matches!(event, InstallEvent::FileSaved(_))),
            (false, |event| {
                matches!(event, InstallEvent::LinkingDefault(_))
            }),
            (true, |event| {
                matches!(event, InstallEvent::LinkingDefault(_))
            }),
        ];
        for (reuse, fails) in cases {
            assert_failed_default_activation_is_undone(reuse, true, Some(fails)).await;
        }
    }
}
