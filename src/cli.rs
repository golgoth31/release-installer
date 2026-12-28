use std::collections::HashSet;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::{Reference, load_reference};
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
    List(ListArgs),
    Version,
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

pub async fn run(cli: Cli) -> crate::Result<()> {
    let output = run_with_api_base(cli, GITHUB_API_BASE).await?;
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(output.as_bytes())?;
    lock.flush()?;
    Ok(())
}

async fn run_with_api_base(cli: Cli, api_base: &str) -> Result<String> {
    let home = dirs::home_dir()
        .ok_or_else(|| Error::InvalidInput("unable to determine home directory".to_owned()))?;
    let config = Config::load(cli.config.as_deref(), &home)?;

    match cli.command {
        Commands::Init => {
            init(&config).await?;
            Ok(String::new())
        }
        Commands::List(args) => list(&config, &args, api_base).await,
        Commands::Version => Ok(version(&config)),
    }
}

#[doc(hidden)]
pub async fn run_with_api_base_for_test(cli: Cli, api_base: &str) -> Result<String> {
    run_with_api_base(cli, api_base).await
}

fn version(_config: &Config) -> String {
    let build = crate::build_info::BUILD;
    format!(
        "Version: {}\nBuild date: {}\nBuild by: {}\n",
        build.version, build.date, build.built_by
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
    paths.iter().map(|path| load_reference(path)).collect()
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
    let client = reqwest::Client::new();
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

async fn init(config: &Config) -> Result<()> {
    tokio::fs::create_dir_all(&config.releases.dir).await?;
    let references_parent = config
        .references
        .dir
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .ok_or_else(|| Error::InvalidInput("references destination has no parent".to_owned()))?;
    tokio::fs::create_dir_all(references_parent).await?;
    existing_references_dir(&config.references.dir)?;

    let transaction = tempfile::Builder::new()
        .prefix(".ri-init-")
        .tempdir_in(references_parent)?;
    let archive = transaction.path().join(DEFINITIONS_ARCHIVE);
    let url = format!(
        "{}/releases/download/latest/{DEFINITIONS_ARCHIVE}",
        config.references.repo.trim_end_matches('/')
    );
    crate::network::download(&reqwest::Client::new(), &url, &archive).await?;

    let staged = transaction.path().join("references");
    tokio::fs::create_dir_all(&staged).await?;
    extract_definition_archive(&archive, &staged)?;
    replace_references(&staged, &config.references.dir, transaction.path())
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

    for name in names {
        let output = destination.join(&name);
        crate::archive::extract_archive(archive_path, &name, &output)?;
        load_reference(&output)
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
    mut rename: F,
) -> Result<()>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let had_previous = existing_references_dir(destination)?;
    let backup = transaction.join("previous");
    if had_previous {
        rename(destination, &backup)?;
    }

    match rename(staged, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            if had_previous && let Err(rollback) = rename(&backup, destination) {
                return Err(Error::InvalidInput(format!(
                    "failed to activate definitions: {error}; rollback failed: {rollback}"
                )));
            }
            Err(Error::Io(error))
        }
    }
}

fn archive_error(error: impl std::fmt::Display) -> Error {
    Error::Archive(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::replace_references_with_rename;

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
        assert!(!transaction.join("previous").exists());
    }
}
