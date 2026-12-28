use std::collections::HashSet;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::{Reference, load_definition, load_reference};
use crate::release::Release;
use crate::{Error, Result};

const DEFINITIONS_ARCHIVE: &str = "ri-releases-definitions.tar.gz";
const GITHUB_API_BASE: &str = "https://api.github.com";

#[derive(Debug, Parser)]
#[command(name = "ri", about = "A tool to download and install binaries")]
pub struct Cli {
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    #[arg(long, global = true)]
    pub debug: bool,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    Init,
    Install(InstallArgs),
    Update(UpdateArgs),
    #[command(hide = true)]
    UpdateDefinitions,
    #[command(alias = "remove")]
    Clean(CleanArgs),
    List(ListArgs),
    Version,
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    #[arg(value_name = "RELEASE")]
    pub release: String,
    #[arg(short = 'v', long)]
    pub version: String,
    #[arg(long = "apiVersion", default_value = "install/v1")]
    pub api_version: String,
    #[arg(short = 'o', long, default_value = "linux")]
    pub os: String,
    #[arg(short = 'a', long, default_value = "amd64")]
    pub arch: String,
    #[arg(short = 'p', long, default_value = "~/bin")]
    pub path: PathBuf,
    #[arg(short = 'd', long)]
    pub default: bool,
    #[arg(short = 'f', long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    #[arg(short = 'p', long, default_value = "~/bin")]
    pub path: PathBuf,
    #[arg(short = 'f', long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    #[arg(value_name = "RELEASE")]
    pub release: Option<String>,
    #[arg(short = 'i', long)]
    pub installed: bool,
    #[arg(short = 'n', long, default_value_t = 5)]
    pub number: usize,
    #[arg(long)]
    pub noformat: bool,
}

#[derive(Debug, clap::Args)]
pub struct CleanArgs {
    pub release: String,
    #[arg(short, long)]
    pub version: Option<String>,
    #[arg(short, long)]
    pub purge: bool,
}

pub async fn run(cli: Cli) -> crate::Result<()> {
    let output = run_with_api_base(cli, GITHUB_API_BASE).await?;
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(output.as_bytes())?;
    lock.flush()?;
    Ok(())
}

async fn run_with_api_base(cli: Cli, api_base: &str) -> Result<String> {
    run_with_api_base_inner(cli, api_base, None).await
}

async fn run_with_api_base_inner(
    cli: Cli,
    api_base: &str,
    isolated_home: Option<&Path>,
) -> Result<String> {
    if matches!(&cli.command, Commands::Version) {
        return Ok(version());
    }

    let home = match isolated_home {
        Some(home) => home.to_path_buf(),
        None => dirs::home_dir()
            .ok_or_else(|| Error::InvalidInput("unable to determine home directory".to_owned()))?,
    };
    let config = Config::load(cli.config.as_deref(), &home)?;

    match cli.command {
        Commands::Init => init(&config).await,
        Commands::Install(args) => {
            let mut release = Release::new(&config, &args.release, &args.version)?;
            release.installed.api_version = args.api_version;
            let options = crate::install::InstallOptions {
                os: args.os,
                arch: args.arch,
                path: args.path,
                default: args.default,
                force: args.force,
            };
            let report = crate::install::install_with_report(&mut release, &options, &home).await?;
            Ok(install_output(&report))
        }
        Commands::Update(args) => {
            let options = crate::update::UpdateOptions {
                path: args.path,
                force: args.force,
            };
            let client = crate::network::client()?;
            crate::update::update(&client, &config, &options, &home).await?;
            Ok(update_output())
        }
        Commands::UpdateDefinitions => {
            let client = crate::network::client()?;
            crate::update::update_definitions(&client, &config).await?;
            Ok(update_output())
        }
        Commands::Clean(args) => clean(&config, &args),
        Commands::List(args) => list(&config, &args, api_base).await,
        Commands::Version => Ok(version()),
    }
}

fn install_output(report: &crate::install::InstallReport) -> String {
    let mut output = format!(
        "Installing {:?}\n» Requested:\n»   Version: {}\n»   OS:      {}\n»   Arch:    {}\n»   Default: {}\n»   Path:    {}\n",
        report.release_name,
        report.version,
        report.os,
        report.arch,
        report.default_requested,
        report.path.display()
    );
    if report.reused {
        output.push_str("✓ This version is already installed\n");
    } else {
        output.push_str("  Release files\n");
        if let Some(url) = &report.checksum_url {
            output.push_str(&format!("» Checksum file: {url}\n"));
        }
        output.push_str(&format!(
            "» Archive file:  {}\n  Downloading files\n",
            report.archive_url
        ));
        output.push_str(&format!(
            "» File saved as: {}\n",
            report.binary_destination.display()
        ));
    }
    if report.default {
        output.push_str(&format!(
            "\n» Creating symlink: {}\n\n✓ Done\n",
            report.link_destination.display()
        ));
    }
    output.push_str("\n✓ Release installed\n");
    output
}

fn clean(config: &Config, args: &CleanArgs) -> Result<String> {
    let versions = match &args.version {
        Some(version) => vec![version.clone()],
        None => Release::new(config, &args.release, "")?.list_versions()?,
    };
    let output_versions = versions.clone();
    let releases = versions
        .into_iter()
        .map(|version| Release::new(config, &args.release, &version))
        .collect::<Result<Vec<_>>>()?;
    crate::remove::remove_all(&releases, args.purge)?;
    if let Some(version) = &args.version {
        return Ok(format!(
            "Cleaning version {version:?} from release {:?}\n✓ Done\n",
            args.release
        ));
    }

    let mut output = format!("Cleaning {:?}\n", args.release);
    for version in output_versions {
        output.push_str(&format!("» Remove files for version {version}\n✓ Done\n"));
    }
    Ok(output)
}

fn version() -> String {
    let build = crate::build_info::BUILD;
    format!(
        "Version: {}\nBuild date: {}\nBuild by: {}\n",
        build.version, build.date, build.built_by
    )
}

fn update_output() -> String {
    format!(
        "\n» Current ri version: {}\nNo need to update ri binary\nUpdating reference definitions\n✓ Done\n",
        crate::build_info::BUILD.version
    )
}

async fn list(config: &Config, args: &ListArgs, api_base: &str) -> Result<String> {
    match (&args.release, args.installed) {
        (Some(name), true) => list_installed_versions(config, name, args.noformat),
        (Some(name), false) => list_github_versions(config, name, args, api_base).await,
        (None, _) => list_references(config, args),
    }
}

fn list_references(config: &Config, args: &ListArgs) -> Result<String> {
    let mut output = String::new();
    if !args.noformat {
        output.push_str(if args.installed {
            "Installed releases"
        } else {
            "Available releases"
        });
        output.push('\n');
    }

    for reference in local_references(config)? {
        let name = reference.metadata.name;
        let release = Release::new(config, &name, "")?;
        let default = release.default_version()?;
        if args.installed && default.is_none() {
            continue;
        }

        match (args.noformat, default) {
            (_, Some(version)) => {
                if args.noformat {
                    output.push_str(&format!("{name} ({version})\n"));
                } else {
                    output.push_str(&format!("√ {name} ({version})\n"));
                }
            }
            (true, None) => output.push_str(&format!("{name}\n")),
            (false, None) => output.push_str(&format!("» {name}\n")),
        }
    }

    if !args.noformat {
        output.push('\n');
    }
    Ok(output)
}

fn local_references(config: &Config) -> Result<Vec<Reference>> {
    if !config.references.dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut paths = Vec::new();
    for entry in WalkDir::new(&config.references.dir) {
        let entry = entry.map_err(|error| Error::InvalidInput(error.to_string()))?;
        if entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "yaml")
        {
            paths.push(entry.into_path());
        }
    }
    paths.sort();
    paths.iter().map(|path| load_definition(path)).collect()
}

fn list_installed_versions(config: &Config, name: &str, noformat: bool) -> Result<String> {
    let release = Release::new(config, name, "")?;
    let default = release.default_version()?;
    let mut output = String::new();
    if !noformat {
        output.push_str(&format!("Installed versions for release {name:?}\n"));
    }

    for version in release.list_versions()? {
        let installed = Release::load(config, name, &version)?;
        output.push_str(&format_version(
            &installed.installed.spec.version,
            default.as_deref(),
            noformat,
        ));
    }
    if !noformat {
        output.push('\n');
    }
    Ok(output)
}

async fn list_github_versions(
    config: &Config,
    name: &str,
    args: &ListArgs,
    api_base: &str,
) -> Result<String> {
    let release = Release::new(config, name, "")?;
    let default = release.default_version()?;
    let client = crate::network::client()?;
    let versions = crate::network::github_versions_at(
        &client,
        api_base,
        &release.reference.spec.repo.owner,
        &release.reference.spec.repo.name,
        args.number,
    )
    .await?;

    let mut output = String::new();
    if !args.noformat {
        output.push_str(&format!("Available versions for release {name:?}\n"));
    }
    for version in versions {
        output.push_str(&format_version(&version, default.as_deref(), args.noformat));
    }
    if !args.noformat {
        output.push('\n');
    }
    Ok(output)
}

fn format_version(version: &str, default: Option<&str>, noformat: bool) -> String {
    if noformat {
        format!("{version}\n")
    } else if default == Some(version) {
        format!("√ {version}\n")
    } else {
        format!("» {version}\n")
    }
}

async fn init(config: &Config) -> Result<String> {
    let mut output = String::from("Initializing release-installer\n  Create Directory\n");
    tokio::fs::create_dir_all(&config.releases.dir).await?;
    let references_parent = config
        .references
        .dir
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| Error::InvalidInput("references destination has no parent".to_owned()))?;
    tokio::fs::create_dir_all(references_parent).await?;
    existing_references_dir(&config.references.dir)?;
    output.push_str("✓ Done\n  Downloading references\n");

    let transaction = tempfile::Builder::new()
        .prefix(".ri-init-")
        .tempdir_in(references_parent)?;
    let archive = transaction.path().join(DEFINITIONS_ARCHIVE);
    let url = format!(
        "{}/releases/download/latest/{DEFINITIONS_ARCHIVE}",
        config.references.repo.trim_end_matches('/')
    );
    let client = crate::network::client()?;
    crate::network::download(&client, &url, &archive).await?;

    let staged = transaction.path().join("references");
    tokio::fs::create_dir_all(&staged).await?;
    extract_definition_archive(&archive, &staged)?;
    replace_references(&staged, &config.references.dir, transaction.path())?;
    Ok(output)
}

fn existing_references_dir(destination: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(destination) {
        Ok(metadata) if metadata.file_type().is_dir() => Ok(true),
        Ok(_) => Err(Error::InvalidInput(
            "references destination is not a regular directory".to_owned(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(Error::Io(error)),
    }
}

fn extract_definition_archive(archive_path: &Path, destination: &Path) -> Result<()> {
    let file = std::fs::File::open(archive_path)?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut names = Vec::new();
    let mut seen = HashSet::new();

    for entry in archive.entries().map_err(archive_error)? {
        let entry = entry.map_err(archive_error)?;
        let path = entry.path().map_err(archive_error)?.into_owned();
        validate_definition_path(&path)?;
        if !entry.header().entry_type().is_file()
            || !path
                .extension()
                .is_some_and(|extension| extension == "yaml")
        {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::Archive("definition name is not UTF-8".to_owned()))?
            .to_owned();
        if !seen.insert(name.clone()) {
            return Err(Error::Archive(format!(
                "duplicate definition basename: {name}"
            )));
        }
        names.push(name);
    }

    if names.is_empty() {
        return Err(Error::Archive(
            "definitions archive contains no YAML definitions".to_owned(),
        ));
    }

    let mut logical_names = HashSet::new();
    for name in names {
        let output = destination.join(&name);
        crate::archive::extract_archive(archive_path, &name, &output)?;
        let mut permissions = std::fs::metadata(&output)?.permissions();
        permissions.set_mode(0o644);
        std::fs::set_permissions(&output, permissions)?;
        let reference = load_reference(&output)
            .map_err(|error| Error::InvalidInput(format!("invalid definition {name}: {error}")))?;
        crate::definitions::validate_definition_activation(
            Path::new(&name),
            &reference,
            &mut logical_names,
        )
        .map_err(|error| Error::InvalidInput(format!("invalid definition {name}: {error}")))?;
    }
    Ok(())
}

fn validate_definition_path(path: &Path) -> Result<()> {
    let mut has_normal_component = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal_component = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Archive("unsafe archive path".to_owned()));
            }
        }
    }
    if !has_normal_component || path.as_os_str().as_bytes().contains(&0) {
        return Err(Error::Archive("unsafe archive path".to_owned()));
    }
    Ok(())
}

fn replace_references(staged: &Path, destination: &Path, transaction: &Path) -> Result<()> {
    replace_references_with_rename(staged, destination, transaction, |from, to| {
        std::fs::rename(from, to)
    })
}

fn replace_references_with_rename<F>(
    staged: &Path,
    destination: &Path,
    transaction: &Path,
    rename: F,
) -> Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    replace_references_with_io(staged, destination, transaction, rename, |path| {
        std::fs::remove_dir_all(path)
    })
}

fn replace_references_with_io<F, C>(
    staged: &Path,
    destination: &Path,
    transaction: &Path,
    mut rename: F,
    mut cleanup: C,
) -> Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
    C: FnMut(&Path) -> std::io::Result<()>,
{
    let had_previous = existing_references_dir(destination)?;
    let backup = if had_previous {
        Some(persistent_backup_path(transaction)?)
    } else {
        None
    };
    if let Some(backup) = &backup {
        rename(destination, backup)?;
    }

    match rename(staged, destination) {
        Ok(()) => {
            if let Some(backup) = backup {
                cleanup(&backup).map_err(|source| Error::Cleanup {
                    path: backup.clone(),
                    source,
                })?;
            }
            Ok(())
        }
        Err(error) => {
            if let Some(backup) = backup
                && let Err(rollback) = rename(&backup, destination)
            {
                return Err(Error::InvalidInput(format!(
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
    match std::fs::symlink_metadata(&backup) {
        Ok(_) => Err(Error::InvalidInput(format!(
            "backup destination already exists: {}",
            backup.display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(backup),
        Err(error) => Err(Error::Io(error)),
    }
}

fn archive_error(error: impl std::fmt::Display) -> Error {
    Error::Archive(error.to_string())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        Cli, Commands, ListArgs, replace_references_with_io, replace_references_with_rename,
        run_with_api_base_inner,
    };
    use crate::config::Config;
    use crate::definitions::Reference;

    struct TestContext {
        _temp: tempfile::TempDir,
        home: PathBuf,
        config_path: PathBuf,
        references_dir: PathBuf,
    }

    impl TestContext {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let config = Config::defaults(temp.path());
            let config_path = temp.path().join("config.yaml");
            let references_dir = config.references.dir.clone();
            std::fs::write(
                &config_path,
                serde_yaml::to_string(&config).expect("failed to serialize test config"),
            )
            .expect("failed to write test config");
            Self {
                home: temp.path().to_path_buf(),
                _temp: temp,
                config_path,
                references_dir,
            }
        }

        fn write_reference(&self, name: &str, owner: &str, repo: &str) {
            std::fs::create_dir_all(&self.references_dir).unwrap();
            let mut reference: Reference =
                serde_yaml::from_str(include_str!("../tests/fixtures/reference.yaml"))
                    .expect("failed to parse reference fixture");
            reference.metadata.name = name.to_owned();
            reference.spec.repo.owner = owner.to_owned();
            reference.spec.repo.name = repo.to_owned();
            reference.spec.file.binary = name.to_owned();
            reference.spec.file.url =
                format!("https://artifacts.example.test/{name}/") + "{{ .Version }}";
            std::fs::write(
                self.references_dir.join(format!("{name}.yaml")),
                serde_yaml::to_string(&reference).expect("failed to serialize reference"),
            )
            .expect("failed to write reference");
        }

        fn list_cli(&self, name: &str, number: usize) -> Cli {
            Cli {
                config: Some(self.config_path.clone()),
                debug: false,
                command: Commands::List(ListArgs {
                    release: Some(name.to_owned()),
                    installed: false,
                    number,
                    noformat: true,
                }),
            }
        }
    }

    #[tokio::test]
    async fn list_release_noformat_uses_private_api_injection_not_artifact_host() {
        let server = httpmock::MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/gohugoio/hugo/releases")
                    .query_param("per_page", "2");
                then.status(200).json_body(serde_json::json!([
                    { "tag_name": "v0.150.0" },
                    { "tag_name": "v0.149.0" }
                ]));
            })
            .await;
        let context = TestContext::new();
        context.write_reference("hugo", "gohugoio", "hugo");

        let output = run_with_api_base_inner(
            context.list_cli("hugo", 2),
            &server.base_url(),
            Some(&context.home),
        )
        .await
        .unwrap();

        assert_eq!(output, "v0.150.0\nv0.149.0\n");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn list_release_noformat_accepts_an_empty_github_response() {
        let server = httpmock::MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/owner/empty/releases");
                then.status(200).json_body(serde_json::json!([]));
            })
            .await;
        let context = TestContext::new();
        context.write_reference("empty", "owner", "empty");

        let output = run_with_api_base_inner(
            context.list_cli("empty", 5),
            &server.base_url(),
            Some(&context.home),
        )
        .await
        .unwrap();

        assert_eq!(output, "");
        mock.assert_async().await;
    }

    #[test]
    fn activation_failure_restores_previous_definitions() {
        let temp = tempfile::tempdir().unwrap();
        let transaction = temp.path().join("transaction");
        let staged = transaction.join("staged");
        let destination = temp.path().join("references");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("hugo.yaml"), b"previous definitions").unwrap();
        std::fs::write(staged.join("hugo.yaml"), b"new definitions").unwrap();
        let mut rename_calls = 0;

        let result =
            replace_references_with_rename(&staged, &destination, &transaction, |from, to| {
                rename_calls += 1;
                if rename_calls == 2 {
                    Err(std::io::Error::other("injected activation failure"))
                } else {
                    std::fs::rename(from, to)
                }
            });

        assert!(matches!(result, Err(crate::Error::Io(_))));
        assert_eq!(rename_calls, 3, "backup, activation, and rollback");
        assert_eq!(
            std::fs::read(destination.join("hugo.yaml")).unwrap(),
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
            .prefix(".ri-init-test-")
            .tempdir_in(temp.path())
            .unwrap();
        let staged = transaction.path().join("staged");
        let destination = temp.path().join("references");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("hugo.yaml"), b"previous definitions").unwrap();
        std::fs::write(staged.join("hugo.yaml"), b"new definitions").unwrap();
        let mut backup_name = transaction.path().file_name().unwrap().to_os_string();
        backup_name.push(".previous");
        let backup = transaction.path().with_file_name(backup_name);

        let error = replace_references_with_io(
            &staged,
            &destination,
            transaction.path(),
            |from, to| std::fs::rename(from, to),
            |_| Err(std::io::Error::other("injected init cleanup failure")),
        )
        .unwrap_err();

        assert!(error.to_string().contains("injected init cleanup failure"));
        assert!(error.to_string().contains(&backup.display().to_string()));
        assert_eq!(
            std::fs::read(destination.join("hugo.yaml")).unwrap(),
            b"new definitions"
        );
        assert_eq!(
            std::fs::read(backup.join("hugo.yaml")).unwrap(),
            b"previous definitions"
        );
    }

    #[test]
    fn double_activation_and_rollback_failure_preserves_sibling_backup() {
        let temp = tempfile::tempdir().unwrap();
        let transaction = tempfile::tempdir_in(temp.path()).unwrap();
        let staged = transaction.path().join("staged");
        let destination = temp.path().join("references");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::create_dir_all(&destination).unwrap();
        std::fs::write(destination.join("hugo.yaml"), b"previous definitions").unwrap();
        std::fs::write(staged.join("hugo.yaml"), b"new definitions").unwrap();
        let mut backup_name = transaction.path().file_name().unwrap().to_os_string();
        backup_name.push(".previous");
        let backup = transaction.path().with_file_name(backup_name);
        let mut rename_calls = 0;

        let result = replace_references_with_rename(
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
        );
        let message = result.unwrap_err().to_string();
        drop(transaction);

        assert_eq!(rename_calls, 3, "backup, activation, and rollback");
        assert_eq!(
            std::fs::read(backup.join("hugo.yaml")).unwrap(),
            b"previous definitions",
            "the only previous copy must survive transaction cleanup"
        );
        assert!(!destination.exists());
        assert!(message.contains("injected activation failure"));
        assert!(message.contains("injected rollback failure"));
        assert!(message.contains(&backup.display().to_string()));
    }
}
