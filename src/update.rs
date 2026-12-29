use std::collections::HashSet;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::archive::{archive_error, validate_archive_path};
use crate::build_info::BUILD;
use crate::config::Config;
use crate::definitions::{definition_name, load_installed, myself_reference, parse_reference};
use crate::fsutil::{cleanup_directories, existing_metadata, expand_home, remove_tree, rename};
use crate::install::{InstallOptions, install_checked_with_progress};
use crate::platform::{host_arch, host_os};
use crate::release::{Release, default_link_path, versioned_binary_path};
use crate::{Error, Result, network, output::Progress};

const DEFINITIONS_ARCHIVE: &str = "ri-releases-definitions.tar.gz";
const DEFINITION_MODE: u32 = 0o644;
const EXECUTABLE_CHECK_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub path: PathBuf,
    pub force: bool,
}

/// Steps of an update, as they happen.
#[derive(Debug)]
pub(crate) enum UpdateEvent<'a> {
    /// Before `latest` is downloaded and installed.
    Updating {
        latest: &'a str,
    },
    /// ri is current; the definitions are refreshed next.
    UpToDate,
    DefinitionsUpdated,
}

pub(crate) struct UpdateHooks<'a, E> {
    pub progress: Option<&'a Progress>,
    pub on_event: E,
}

#[cfg(test)]
pub(crate) async fn update(
    client: &reqwest::Client,
    config: &Config,
    options: &UpdateOptions,
    home: &Path,
    api_base: &str,
    reexec: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    update_with_progress(
        client,
        config,
        options,
        home,
        api_base,
        UpdateHooks {
            progress: None,
            on_event: |_: UpdateEvent<'_>| Ok(()),
        },
        reexec,
    )
    .await
}

/// Updates ri and hands over to the new version, or refreshes the definitions if ri is current.
pub(crate) async fn update_with_progress<E>(
    client: &reqwest::Client,
    config: &Config,
    options: &UpdateOptions,
    home: &Path,
    api_base: &str,
    hooks: UpdateHooks<'_, E>,
    reexec: impl FnOnce(&Path) -> Result<()>,
) -> Result<()>
where
    E: FnMut(UpdateEvent<'_>) -> Result<()>,
{
    let UpdateHooks {
        progress,
        mut on_event,
    } = hooks;
    let reference = myself_reference(config);
    let versions = network::github_versions_at(
        client,
        api_base,
        &reference.spec.repo.owner,
        &reference.spec.repo.name,
        1,
    )
    .await?;
    let latest = versions
        .first()
        .ok_or_else(|| Error::InvalidInput("no releases found".to_owned()))?
        .clone();
    validate_update_version(&latest)?;

    if BUILD.version != latest.as_str() || options.force {
        let mut release = Release::new(config, "myself", &latest)?;
        let install_options = InstallOptions {
            os: host_os(),
            arch: host_arch(),
            path: options.path.clone(),
            default: true,
            force: options.force,
        };
        on_event(UpdateEvent::Updating { latest: &latest })?;
        // Checking the staged binary keeps a release that cannot run from replacing this one.
        let installed = install_checked_with_progress(
            &mut release,
            &install_options,
            home,
            progress,
            async |binary| validate_executable_version(binary, &latest).await,
        )
        .await;
        match installed {
            Err(Error::Committed(leftovers)) => log::warn!("{leftovers}"),
            result => result?,
        }
        let binary = validate_installed_binary(&release, &latest, &options.path, home).await?;
        return reexec(&binary);
    }

    on_event(UpdateEvent::UpToDate)?;
    update_definitions_with_progress(client, config, LocalDefinitions::Discard, progress).await?;
    on_event(UpdateEvent::DefinitionsUpdated)
}

/// Builds the arguments for the newly installed `ri`.
///
/// It only refreshes definitions: repeating `update --force` would re-execute forever.
pub fn reexec_args(config: Option<&Path>, debug: bool) -> Vec<OsString> {
    let mut args = Vec::new();
    if let Some(config) = config {
        args.push("--config".into());
        args.push(config.into());
    }
    if debug {
        args.push("--debug".into());
    }
    args.push("update-definitions".into());
    args
}

fn validate_update_version(version: &str) -> Result<()> {
    if version.trim().is_empty()
        || version.contains("..")
        || version.contains('/')
        || version.contains('\\')
        || version.contains('\0')
    {
        return Err(Error::InvalidInput("invalid update version".to_owned()));
    }
    Ok(())
}

async fn validate_installed_binary(
    release: &Release,
    version: &str,
    install_path: &Path,
    home: &Path,
) -> Result<PathBuf> {
    validate_update_version(version)?;
    let link_base = expand_home(install_path, home)?;
    let binary = versioned_binary_path(&link_base, "ri", "", version)?;
    let metadata = std::fs::symlink_metadata(&binary)?;
    if !metadata.is_file() {
        return Err(Error::InvalidInput(format!(
            "installed update binary is not a regular file: {}",
            binary.display()
        )));
    }

    let canonical_binary = binary.canonicalize()?;
    if !canonical_binary.starts_with(link_base.canonicalize()?) {
        return Err(Error::InvalidInput(
            "installed update binary escapes its installation directory".to_owned(),
        ));
    }

    let installed = load_installed(&release.paths.version_file)?;
    if installed.spec.version != version || installed.spec.binary != "ri" {
        return Err(Error::InvalidInput(
            "installed update manifest does not match the requested version".to_owned(),
        ));
    }

    let link = default_link_path(&link_base, "ri", "")?;
    let link_metadata = std::fs::symlink_metadata(&link)?;
    if !link_metadata.file_type().is_symlink() {
        return Err(Error::InvalidInput(format!(
            "installed update link is not a symlink: {}",
            link.display()
        )));
    }
    let target = std::fs::read_link(&link)?;
    let resolved = link.with_file_name("").join(target);
    if resolved.canonicalize()? != canonical_binary {
        return Err(Error::InvalidInput(
            "installed update link does not target the requested version".to_owned(),
        ));
    }

    validate_executable_version(&binary, version).await?;
    Ok(binary)
}

async fn validate_executable_version(binary: &Path, expected: &str) -> Result<()> {
    validate_executable_version_with_timeout(binary, expected, EXECUTABLE_CHECK_TIMEOUT).await
}

async fn validate_executable_version_with_timeout(
    binary: &Path,
    expected: &str,
    timeout: Duration,
) -> Result<()> {
    // `ri version` prints this line first; see `cli::version`.
    let mut command = tokio::process::Command::new(binary);
    command.arg("version").kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| {
            Error::InvalidInput(format!(
                "update binary version check timed out after {} ms",
                timeout.as_millis()
            ))
        })?
        .map_err(|error| Error::Io(error).at(binary))?;
    if !output.status.success() {
        return Err(Error::InvalidInput(format!(
            "update binary version check exited with {}",
            output.status
        )));
    }
    let stdout = String::from_utf8(output.stdout).map_err(|error| {
        Error::InvalidInput(format!(
            "update binary version output is not UTF-8: {error}"
        ))
    })?;
    let reported = stdout
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("Version: "))
        .ok_or_else(|| Error::InvalidInput("update binary did not report a version".to_owned()))?;
    if reported != expected {
        return Err(Error::InvalidInput(format!(
            "update binary version mismatch: expected {expected}, got {reported}"
        )));
    }
    Ok(())
}

pub(crate) fn reexec(binary: &Path, args: &[OsString]) -> Result<()> {
    let mut command = Command::new(binary);
    if let Some(arg0) = std::env::args_os().next() {
        command.arg0(arg0);
    }
    let error = command.args(args).exec();
    Err(Error::Io(error).at(binary))
}

/// What happens to definitions that the published archive does not contain.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalDefinitions {
    Keep,
    Discard,
}

pub(crate) async fn update_definitions_with_progress(
    client: &reqwest::Client,
    config: &Config,
    local: LocalDefinitions,
    progress: Option<&Progress>,
) -> Result<()> {
    let destination = &config.references.dir;
    let parent = destination
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| Error::InvalidInput("definitions destination has no parent".to_owned()))?;
    existing_definitions_dir(destination)?;
    std::fs::create_dir_all(parent)?;

    let transaction = tempfile::Builder::new()
        .prefix(".ri-update-")
        .tempdir_in(parent)?;
    let archive_path = transaction.path().join(DEFINITIONS_ARCHIVE);
    let url = format!(
        "{}/releases/download/latest/{DEFINITIONS_ARCHIVE}",
        config.references.repo.trim_end_matches('/')
    );
    network::download_with_progress(client, &url, &archive_path, progress).await?;

    let staged = transaction.path().join("references");
    std::fs::create_dir(&staged)?;
    extract_definition_archive(&archive_path, &staged)?;
    if local == LocalDefinitions::Keep && existing_definitions_dir(destination)? {
        copy_missing_entries(destination, &staged)?;
    }
    replace_definitions(
        &staged,
        destination,
        transaction.path(),
        rename,
        remove_tree,
    )
}

fn existing_definitions_dir(destination: &Path) -> Result<bool> {
    match existing_metadata(destination)? {
        Some(metadata) if metadata.is_dir() => Ok(true),
        Some(_) => Err(Error::InvalidInput(
            "definitions destination is not a regular directory".to_owned(),
        )),
        None => Ok(false),
    }
}

fn copy_missing_entries(source: &Path, destination: &Path) -> Result<()> {
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if existing_metadata(&target)?.is_some() {
            continue;
        }
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            std::fs::create_dir(&target)?;
            copy_missing_entries(&entry.path(), &target)?;
        } else if file_type.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &target)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|error| Error::Io(error).at(&target))?;
        }
    }
    Ok(())
}

fn extract_definition_archive(archive_path: &Path, destination: &Path) -> Result<()> {
    let file = std::fs::File::open(archive_path)?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut seen = HashSet::new();

    for entry in archive.entries().map_err(archive_error)? {
        let mut entry = entry.map_err(archive_error)?;
        let path = entry.path().map_err(archive_error)?.into_owned();
        validate_archive_path(&path)?;
        if !entry.header().entry_type().is_file()
            || !path
                .extension()
                .is_some_and(|extension| extension == "yaml")
        {
            continue;
        }
        let name = definition_name(&path)?.to_owned();
        if !seen.insert(name.clone()) {
            return Err(Error::Archive(format!("duplicate definition: {name}")));
        }
        let mut contents = Vec::new();
        entry.read_to_end(&mut contents).map_err(archive_error)?;
        parse_reference(&contents).map_err(|error| {
            Error::InvalidInput(format!("invalid definition {name}.yaml: {error}"))
        })?;
        // The staging directory is activated as a whole, so single files need no atomic write.
        let output = destination.join(format!("{name}.yaml"));
        std::fs::write(&output, &contents)?;
        std::fs::set_permissions(&output, std::fs::Permissions::from_mode(DEFINITION_MODE))?;
    }

    if seen.is_empty() {
        return Err(Error::Archive(
            "definitions archive contains no YAML definitions".to_owned(),
        ));
    }
    Ok(())
}

fn replace_definitions<F, C>(
    staged: &Path,
    destination: &Path,
    transaction: &Path,
    mut rename: F,
    cleanup: C,
) -> Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
    C: FnMut(&Path) -> std::io::Result<()>,
{
    let had_previous = existing_definitions_dir(destination)?;
    let backup = if had_previous {
        Some(persistent_backup_path(transaction)?)
    } else {
        None
    };
    if let Some(backup) = &backup {
        rename(destination, backup)?;
    }

    match rename(staged, destination) {
        Ok(()) => cleanup_directories(backup.as_deref(), cleanup).map_err(Error::committed),
        Err(error) => {
            if let Some(backup) = backup
                && let Err(rollback) = rename(&backup, destination)
            {
                return Err(Error::Rollback(format!(
                    "definitions transaction failed: activation error: {error}; rollback error: {rollback}; previous definitions preserved at {}",
                    backup.display()
                )));
            }
            Err(Error::Io(error))
        }
    }
}

fn persistent_backup_path(transaction: &Path) -> Result<PathBuf> {
    let name = transaction
        .file_name()
        .ok_or_else(|| Error::InvalidInput("transaction directory has no name".to_owned()))?;
    let mut backup_name = name.to_os_string();
    backup_name.push(".previous");
    let backup = transaction.with_file_name(backup_name);
    if existing_metadata(&backup)?.is_some() {
        return Err(Error::InvalidInput(format!(
            "backup destination already exists: {}",
            backup.display()
        )));
    }
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use sha2::{Digest, Sha256};

    use super::{
        UpdateEvent, UpdateHooks, UpdateOptions, extract_definition_archive, remove_tree,
        replace_definitions, update, update_with_progress,
        validate_executable_version_with_timeout, validate_installed_binary,
        validate_update_version,
    };
    use crate::build_info::BUILD;
    use crate::config::Config;
    use crate::definitions::{Reference, load_installed, load_reference};
    use crate::output::Output;
    use crate::release::Release;
    use crate::{Error, Result};

    fn definitions_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, contents) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mode(0o644);
            header.set_size(contents.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, name, *contents)
                .expect("failed to append definitions fixture");
        }
        builder
            .into_inner()
            .expect("failed to finish tar builder")
            .finish()
            .expect("failed to finish gzip fixture")
    }

    fn reference_yaml(name: &str) -> String {
        let mut reference: Reference =
            serde_yaml::from_str(include_str!("../tests/fixtures/reference.yaml"))
                .expect("failed to parse reference fixture");
        reference.metadata.name = name.to_owned();
        serde_yaml::to_string(&reference).expect("failed to serialize reference fixture")
    }

    fn version_script(version: &str) -> Vec<u8> {
        format!(
            "#!/bin/sh\nprintf 'Version: %s\\nBuild date: test\\nBuild by: test\\n' '{version}'\n"
        )
        .into_bytes()
    }

    struct InstalledBinaryFixture {
        _temp: tempfile::TempDir,
        home: PathBuf,
        release: Release,
        bin: PathBuf,
    }

    impl InstalledBinaryFixture {
        fn new(version: &str, contents: &[u8], mode: u32) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let home = temp.path().join("home");
            let bin = temp.path().join("bin");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&bin).unwrap();
            let config = Config::defaults(&home);
            let mut release = Release::new(&config, "myself", version).unwrap();
            std::fs::create_dir_all(&release.paths.install_dir).unwrap();
            let binary = bin.join(format!("ri_{version}"));
            std::fs::write(&binary, contents).unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(mode)).unwrap();
            release.installed.spec.os = "linux".to_owned();
            release.installed.spec.arch = "amd64".to_owned();
            release.installed.spec.path = bin.to_string_lossy().into_owned();
            release.installed.spec.default = true;
            std::fs::write(
                &release.paths.version_file,
                serde_yaml::to_string(&release.installed).unwrap(),
            )
            .unwrap();
            std::os::unix::fs::symlink(&binary, bin.join("ri")).unwrap();
            Self {
                _temp: temp,
                home,
                release,
                bin,
            }
        }

        async fn validate(&self, version: &str) -> Result<PathBuf> {
            validate_installed_binary(&self.release, version, &self.bin, &self.home).await
        }
    }

    fn test_config(home: &Path, artifact_base: &str, definitions_base: &str) -> Config {
        let mut config = Config::defaults(home);
        config.repo = artifact_base.to_owned();
        config.references.repo = definitions_base.to_owned();
        config
    }

    fn write_previous_definitions(config: &Config) -> PathBuf {
        std::fs::create_dir_all(&config.references.dir).unwrap();
        let previous = config.references.dir.join("previous.yaml");
        std::fs::write(&previous, b"previous definitions").unwrap();
        previous
    }

    fn no_reexec(_: &Path) -> Result<()> {
        panic!("re-exec should not happen")
    }

    fn assert_no_transaction_artifacts(config: &Config) {
        let parent = config.references.dir.parent().unwrap();
        let artifacts: Vec<_> = std::fs::read_dir(parent)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(".ri-update-"))
            })
            .collect();
        assert!(
            artifacts.is_empty(),
            "transaction artifacts remain: {artifacts:?}"
        );
    }

    #[tokio::test]
    async fn empty_github_release_list_returns_no_releases_found() {
        let server = httpmock::MockServer::start_async().await;
        let releases = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases")
                    .query_param("per_page", "1");
                then.status(200).json_body(serde_json::json!([]));
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = test_config(&home, "https://artifacts.example.test", &server.base_url());
        let previous = write_previous_definitions(&config);

        let result = update(
            &crate::network::client().unwrap(),
            &config,
            &UpdateOptions {
                path: temp.path().join("bin"),
                force: false,
            },
            &home,
            &server.base_url(),
            no_reexec,
        )
        .await;

        match result {
            Err(Error::InvalidInput(message)) => assert_eq!(message, "no releases found"),
            other => panic!("expected no releases found, got {other:?}"),
        }
        assert_eq!(std::fs::read(previous).unwrap(), b"previous definitions");
        releases.assert_async().await;
    }

    #[tokio::test]
    async fn failed_definitions_download_preserves_the_old_directory() {
        let server = httpmock::MockServer::start_async().await;
        let latest = BUILD.version.to_owned();
        let releases = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases")
                    .query_param("per_page", "1");
                then.status(200)
                    .json_body(serde_json::json!([{ "tag_name": latest }]));
            })
            .await;
        let download = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/releases/download/latest/ri-releases-definitions.tar.gz");
                then.status(503).body("unavailable");
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = test_config(&home, "https://artifacts.example.test", &server.base_url());
        let previous = write_previous_definitions(&config);

        let result = update(
            &crate::network::client().unwrap(),
            &config,
            &UpdateOptions {
                path: temp.path().join("bin"),
                force: false,
            },
            &home,
            &server.base_url(),
            no_reexec,
        )
        .await;

        assert!(matches!(result, Err(Error::Http(_))));
        assert_eq!(std::fs::read(previous).unwrap(), b"previous definitions");
        assert!(!config.references.dir.join("broken.yaml").exists());
        assert_no_transaction_artifacts(&config);
        releases.assert_async().await;
        download.assert_async().await;
    }

    #[tokio::test]
    async fn validated_definitions_replace_the_old_directory() {
        let server = httpmock::MockServer::start_async().await;
        let latest = BUILD.version.to_owned();
        let releases = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases")
                    .query_param("per_page", "1");
                then.status(200)
                    .json_body(serde_json::json!([{ "tag_name": latest }]));
            })
            .await;
        let hugo = reference_yaml("hugo");
        let archive = definitions_archive(&[
            ("nested/hugo.yaml", hugo.as_bytes()),
            ("README.md", b"definitions".as_slice()),
        ]);
        let download = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/releases/download/latest/ri-releases-definitions.tar.gz");
                then.status(200).body(archive);
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = test_config(&home, "https://artifacts.example.test", &server.base_url());
        let previous = write_previous_definitions(&config);

        update(
            &crate::network::client().unwrap(),
            &config,
            &UpdateOptions {
                path: temp.path().join("bin"),
                force: false,
            },
            &home,
            &server.base_url(),
            no_reexec,
        )
        .await
        .unwrap();

        assert!(!previous.exists());
        assert_eq!(
            load_reference(&config.references.dir.join("hugo.yaml"))
                .unwrap()
                .metadata
                .name,
            "hugo"
        );
        assert!(!config.references.dir.join("README.md").exists());
        assert_eq!(
            std::fs::metadata(config.references.dir.join("hugo.yaml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o644
        );
        assert_no_transaction_artifacts(&config);
        releases.assert_async().await;
        download.assert_async().await;
    }

    #[tokio::test]
    async fn definitions_update_renders_progress_when_requested() {
        let server = httpmock::MockServer::start_async().await;
        let latest = BUILD.version.to_owned();
        let releases = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases")
                    .query_param("per_page", "1");
                then.status(200)
                    .json_body(serde_json::json!([{ "tag_name": latest }]));
            })
            .await;
        let archive = definitions_archive(&[("hugo.yaml", reference_yaml("hugo").as_bytes())]);
        let download = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/releases/download/latest/ri-releases-definitions.tar.gz");
                then.status(200).body(archive);
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = test_config(&home, "https://artifacts.example.test", &server.base_url());
        let output = Output::buffered(false, true);
        let progress = output.progress();
        let mut events = Vec::new();

        update_with_progress(
            &crate::network::client().unwrap(),
            &config,
            &UpdateOptions {
                path: temp.path().join("bin"),
                force: false,
            },
            &home,
            &server.base_url(),
            UpdateHooks {
                progress: Some(&progress),
                on_event: |event: UpdateEvent<'_>| {
                    events.push(format!("{event:?}"));
                    Ok(())
                },
            },
            no_reexec,
        )
        .await
        .unwrap();

        let rendered = output.contents();
        assert!(rendered.contains("\r\u{1b}[K["), "{rendered:?}");
        assert!(rendered.contains("100.0%"), "{rendered:?}");
        assert_eq!(events, ["UpToDate", "DefinitionsUpdated"]);
        releases.assert_async().await;
        download.assert_async().await;
    }

    #[tokio::test]
    async fn self_update_installs_and_reexecs_definitions_only() {
        let api_server = httpmock::MockServer::start_async().await;
        let artifact_server = httpmock::MockServer::start_async().await;
        let latest = if BUILD.version == "v9.9.9" {
            "v9.9.10"
        } else {
            "v9.9.9"
        };
        let releases = api_server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases")
                    .query_param("per_page", "1");
                then.status(200)
                    .json_body(serde_json::json!([{ "tag_name": latest }]));
            })
            .await;
        let os = crate::platform::host_os();
        let arch = asset_arch();
        let asset = format!("ri_{latest}_{os}_{arch}");
        let binary = version_script(latest);
        let artifact = artifact_server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path(format!("/releases/download/{latest}/{asset}"));
                then.status(200).body(binary.clone());
            })
            .await;
        let checksum = format!("{}  {}\n", hex::encode(Sha256::digest(&binary)), asset);
        let checksum_mock = artifact_server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET).path(format!(
                    "/releases/download/{latest}/ri_{latest}_SHA256SUMS.txt"
                ));
                then.status(200).body(checksum);
            })
            .await;
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let config = test_config(
            &home,
            &artifact_server.base_url(),
            &artifact_server.base_url(),
        );
        let previous = write_previous_definitions(&config);
        let bin = temp.path().join("bin");
        let mut reexecuted = None;
        let output = Output::buffered(false, true);
        let progress = output.progress();
        let mut events = Vec::new();

        update_with_progress(
            &crate::network::client().unwrap(),
            &config,
            &UpdateOptions {
                path: bin.clone(),
                force: true,
            },
            &home,
            &api_server.base_url(),
            UpdateHooks {
                progress: Some(&progress),
                on_event: |event: UpdateEvent<'_>| {
                    events.push(format!("{event:?}"));
                    Ok(())
                },
            },
            |path| {
                reexecuted = Some(path.to_path_buf());
                Ok(())
            },
        )
        .await
        .unwrap();

        let expected_binary = bin.join(format!("ri_{latest}"));
        assert_eq!(events, [format!("Updating {{ latest: {latest:?} }}")]);
        assert!(output.contents().contains("100.0%"));
        assert_eq!(reexecuted.as_ref(), Some(&expected_binary));
        assert_eq!(std::fs::read(&expected_binary).unwrap(), binary);
        let manifest = config
            .releases
            .dir
            .join("myself")
            .join(format!("{latest}.yaml"));
        assert_eq!(load_installed(&manifest).unwrap().spec.version, latest);
        assert_eq!(std::fs::read_link(bin.join("ri")).unwrap(), expected_binary);
        assert_eq!(std::fs::read(previous).unwrap(), b"previous definitions");
        releases.assert_async().await;
        artifact.assert_async().await;
        checksum_mock.assert_async().await;
    }

    /// Release assets use `armv7` for the architecture that `--arch` calls `arm`.
    fn asset_arch() -> String {
        match crate::platform::host_arch().as_str() {
            "arm" => "armv7".to_owned(),
            other => other.to_owned(),
        }
    }

    /// Serves one ri release whose binary reports `reported`.
    async fn serve_release(server: &httpmock::MockServer, version: &str, reported: &str) {
        let binary = version_script(reported);
        let mut release = Release::new(&Config::defaults(Path::new("/")), "myself", version)
            .unwrap()
            .installed
            .spec;
        let reference = crate::definitions::myself_reference(&Config::defaults(Path::new("/")));
        release.os = crate::platform::host_os();
        release.arch = asset_arch();
        let asset = crate::template::render(&reference.spec.file.src, &release).unwrap();
        let checksum = format!("{}  {asset}\n", hex::encode(Sha256::digest(&binary)));
        let checksum_file =
            crate::template::render(&reference.spec.checksum.file, &release).unwrap();
        for (path, body) in [(asset, binary), (checksum_file, checksum.into_bytes())] {
            server
                .mock_async(|when, then| {
                    when.method(httpmock::Method::GET)
                        .path(format!("/releases/download/{version}/{path}"));
                    then.status(200).body(body);
                })
                .await;
        }
        server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases");
                then.status(200)
                    .json_body(serde_json::json!([{ "tag_name": version }]));
            })
            .await;
    }

    /// Returns whether the update succeeded and whether it re-executed the new binary.
    async fn run_update(
        server: &httpmock::MockServer,
        home: &Path,
        force: bool,
    ) -> (Result<()>, bool) {
        let bin = home.join("bin");
        let config = test_config(home, &server.base_url(), &server.base_url());
        let mut reexecuted = false;
        let result = update(
            &crate::network::client().unwrap(),
            &config,
            &UpdateOptions {
                path: bin.clone(),
                force,
            },
            home,
            &server.base_url(),
            |_| {
                reexecuted = true;
                Ok(())
            },
        )
        .await;
        (result, reexecuted)
    }

    #[tokio::test]
    async fn self_update_runs_for_a_new_version_or_with_force() {
        for (version, force, expected) in [
            (BUILD.version, false, false),
            (BUILD.version, true, true),
            ("v9.9.9", false, true),
            ("v9.9.9", true, true),
        ] {
            let server = httpmock::MockServer::start_async().await;
            serve_release(&server, version, version).await;
            let archive = definitions_archive(&[("hugo.yaml", reference_yaml("hugo").as_bytes())]);
            server
                .mock_async(|when, then| {
                    when.method(httpmock::Method::GET)
                        .path("/releases/download/latest/ri-releases-definitions.tar.gz");
                    then.status(200).body(archive);
                })
                .await;
            let temp = tempfile::tempdir().unwrap();

            let (result, reexecuted) = run_update(&server, temp.path(), force).await;

            result.unwrap();
            assert_eq!(reexecuted, expected, "version {version}, force {force}");
        }
    }

    #[tokio::test]
    async fn a_rejected_self_update_keeps_the_working_version() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let good = httpmock::MockServer::start_async().await;
        serve_release(&good, "v9.0.0", "v9.0.0").await;
        run_update(&good, home, true).await.0.unwrap();
        let bad = httpmock::MockServer::start_async().await;
        serve_release(&bad, "v9.9.9", "master").await;

        let (result, reexecuted) = run_update(&bad, home, false).await;

        let error = result.unwrap_err().to_string();
        assert!(error.contains("expected v9.9.9, got master"), "{error}");
        assert!(!reexecuted);
        let bin = home.join("bin");
        assert_eq!(
            std::fs::read_link(bin.join("ri")).unwrap(),
            bin.join("ri_v9.0.0")
        );
        assert_eq!(
            std::fs::read(bin.join("ri_v9.0.0")).unwrap(),
            version_script("v9.0.0")
        );
        assert!(!bin.join("ri_v9.9.9").exists());
        let releases = Config::defaults(home).releases.dir.join("myself");
        assert_eq!(
            std::fs::read_to_string(releases.join("default")).unwrap(),
            "v9.0.0"
        );
        assert!(!releases.join("v9.9.9.yaml").exists());
    }

    #[tokio::test]
    async fn a_binary_that_fails_after_reporting_its_version_is_rejected() {
        let mut script = version_script("v9.9.9");
        script.extend_from_slice(b"exit 1\n");
        let fixture = InstalledBinaryFixture::new("v9.9.9", &script, 0o755);

        let error = fixture.validate("v9.9.9").await.unwrap_err();

        assert!(error.to_string().contains("exited with"), "{error}");
    }

    #[tokio::test]
    async fn a_link_to_another_version_is_rejected_before_reexec() {
        let fixture = InstalledBinaryFixture::new("v9.9.9", &version_script("v9.9.9"), 0o755);
        let other = fixture.bin.join("ri_v1.0.0");
        std::fs::write(&other, b"other").unwrap();
        std::fs::remove_file(fixture.bin.join("ri")).unwrap();
        std::os::unix::fs::symlink(&other, fixture.bin.join("ri")).unwrap();

        let error = fixture.validate("v9.9.9").await.unwrap_err();

        assert!(error.to_string().contains("does not target"), "{error}");
    }

    #[tokio::test]
    async fn executable_validation_interrupts_a_hung_binary_at_its_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("hung-ri");
        std::fs::write(&binary, b"#!/bin/sh\nsleep 10\n").unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();

        let error = validate_executable_version_with_timeout(
            &binary,
            "v9.9.9",
            std::time::Duration::from_millis(100),
        )
        .await
        .unwrap_err();

        assert!(error.to_string().contains("timed out"), "{error}");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[tokio::test]
    async fn wrong_executable_version_is_rejected_before_reexec() {
        let fixture = InstalledBinaryFixture::new("v9.9.9", &version_script("v0.0.1"), 0o755);

        let error = fixture.validate("v9.9.9").await.unwrap_err();

        assert!(error.to_string().contains("version"), "{error}");
    }

    #[tokio::test]
    async fn non_executable_installed_binary_is_rejected_before_reexec() {
        let fixture = InstalledBinaryFixture::new("v9.9.9", &version_script("v9.9.9"), 0o644);

        assert!(fixture.validate("v9.9.9").await.is_err());
    }

    #[test]
    fn definitions_are_stored_under_their_filename() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("definitions.tar.gz");
        let hugo = reference_yaml("hugo");
        std::fs::write(
            &archive,
            definitions_archive(&[("foo.yaml", hugo.as_bytes())]),
        )
        .unwrap();

        extract_definition_archive(&archive, temp.path()).unwrap();

        assert_eq!(
            std::fs::read_to_string(temp.path().join("foo.yaml")).unwrap(),
            hugo
        );
    }

    #[test]
    fn activation_failure_restores_previous_definitions() {
        let temp = tempfile::tempdir().unwrap();
        let transaction = temp.path().join("transaction");
        let staged = transaction.join("staged");
        let destination = temp.path().join("references");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("previous.yaml"), b"previous definitions").unwrap();
        std::fs::write(staged.join("hugo.yaml"), b"new definitions").unwrap();
        let mut rename_calls = 0;

        let result = replace_definitions(
            &staged,
            &destination,
            &transaction,
            |from, to| {
                rename_calls += 1;
                if rename_calls == 2 {
                    Err(std::io::Error::other("injected activation failure"))
                } else {
                    std::fs::rename(from, to)
                }
            },
            remove_tree,
        );

        assert!(matches!(result, Err(Error::Io(_))));
        assert_eq!(rename_calls, 3, "backup, activation, and rollback");
        assert_eq!(
            std::fs::read(destination.join("previous.yaml")).unwrap(),
            b"previous definitions"
        );
        assert_eq!(
            std::fs::read(staged.join("hugo.yaml")).unwrap(),
            b"new definitions"
        );
        assert!(!temp.path().join("transaction.previous").exists());
    }

    #[test]
    fn cleanup_failure_after_activation_is_checked_without_rollback() {
        let temp = tempfile::tempdir().unwrap();
        let transaction = tempfile::Builder::new()
            .prefix(".ri-update-test-")
            .tempdir_in(temp.path())
            .unwrap();
        let staged = transaction.path().join("staged");
        let destination = temp.path().join("references");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("previous.yaml"), b"previous definitions").unwrap();
        std::fs::write(staged.join("hugo.yaml"), b"new definitions").unwrap();
        let mut backup_name = transaction.path().file_name().unwrap().to_os_string();
        backup_name.push(".previous");
        let backup = transaction.path().with_file_name(backup_name);

        let error = replace_definitions(
            &staged,
            &destination,
            transaction.path(),
            |from, to| std::fs::rename(from, to),
            |_| Err(std::io::Error::other("injected update cleanup failure")),
        )
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("injected update cleanup failure")
        );
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert_eq!(
            std::fs::read(destination.join("hugo.yaml")).unwrap(),
            b"new definitions"
        );
        assert_eq!(
            std::fs::read(backup.join("previous.yaml")).unwrap(),
            b"previous definitions"
        );
    }

    #[test]
    fn double_activation_and_rollback_failure_preserves_sibling_backup() {
        let temp = tempfile::tempdir().unwrap();
        let transaction = tempfile::Builder::new()
            .prefix(".ri-update-test-")
            .tempdir_in(temp.path())
            .unwrap();
        let staged = transaction.path().join("staged");
        let destination = temp.path().join("references");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("previous.yaml"), b"previous definitions").unwrap();
        std::fs::write(staged.join("hugo.yaml"), b"new definitions").unwrap();
        let mut backup_name = transaction.path().file_name().unwrap().to_os_string();
        backup_name.push(".previous");
        let backup = transaction.path().with_file_name(backup_name);
        let mut rename_calls = 0;

        let result = replace_definitions(
            &staged,
            &destination,
            transaction.path(),
            |from, to| {
                rename_calls += 1;
                match rename_calls {
                    2 => Err(std::io::Error::other("injected activation failure")),
                    3 => Err(std::io::Error::other("injected rollback failure")),
                    _ => std::fs::rename(from, to),
                }
            },
            remove_tree,
        );
        let message = result.unwrap_err().to_string();
        drop(transaction);

        assert_eq!(rename_calls, 3, "backup, activation, and rollback");
        assert_eq!(
            std::fs::read(backup.join("previous.yaml")).unwrap(),
            b"previous definitions"
        );
        assert!(!destination.exists());
        assert!(message.contains("injected activation failure"));
        assert!(message.contains("injected rollback failure"));
        assert!(message.contains(&backup.display().to_string()));
    }

    #[tokio::test]
    async fn executable_validation_ignores_broken_default_config_with_valid_custom_config() {
        let fixture = InstalledBinaryFixture::new("v9.9.9", &version_script("v9.9.9"), 0o755);
        let state = fixture.home.join(".release-installer");
        std::fs::create_dir_all(&state).unwrap();
        let default = state.join("release-installer.yaml");
        std::fs::write(&default, b"default: [broken").unwrap();
        let custom = fixture._temp.path().join("custom.yaml");
        let custom_contents = b"repo: https://example.test/custom\n";
        std::fs::write(&custom, custom_contents).unwrap();

        let result = fixture.validate("v9.9.9").await;

        assert!(result.is_ok(), "{result:?}");
        assert_eq!(std::fs::read(default).unwrap(), b"default: [broken");
        assert_eq!(std::fs::read(custom).unwrap(), custom_contents);
    }

    #[test]
    fn unsafe_update_versions_are_rejected() {
        for version in ["", "../v1.2.3", "v1/2", "v1\\2", "v1..2"] {
            assert!(
                validate_update_version(version).is_err(),
                "accepted unsafe version {version:?}"
            );
        }
        assert!(validate_update_version("v1.2.3").is_ok());
    }
}
