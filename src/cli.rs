use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::{Reference, load_reference};
use crate::release::Release;
use crate::{Error, Result};

const DEFINITIONS_ARCHIVE: &str = "ri-releases-definitions.tar.gz";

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
    let home = dirs::home_dir()
        .ok_or_else(|| Error::InvalidInput("unable to determine home directory".to_owned()))?;
    let config = Config::load(cli.config.as_deref(), &home)?;

    match cli.command {
        Commands::Init => init(&config).await,
        Commands::List(args) => list(&config, &args).await,
        Commands::Version => version(&config),
    }
}

fn version(_config: &Config) -> Result<()> {
    let build = crate::build_info::BUILD;
    println!(
        "Version: {}\nBuild date: {}\nBuild by: {}",
        build.version, build.date, build.built_by
    );
    Ok(())
}

async fn list(config: &Config, args: &ListArgs) -> Result<()> {
    match (&args.release, args.installed) {
        (Some(name), true) => list_installed_versions(config, name, args.noformat),
        (Some(name), false) => list_github_versions(config, name, args).await,
        (None, _) => list_references(config, args),
    }
}

fn list_references(config: &Config, args: &ListArgs) -> Result<()> {
    if !args.noformat {
        println!(
            "{}",
            if args.installed {
                "Installed releases"
            } else {
                "Available releases"
            }
        );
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
                    println!("{name} ({version})");
                } else {
                    println!("√ {name} ({version})");
                }
            }
            (true, None) => println!("{name}"),
            (false, None) => println!("» {name}"),
        }
    }

    if !args.noformat {
        println!();
    }
    Ok(())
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

fn list_installed_versions(config: &Config, name: &str, noformat: bool) -> Result<()> {
    let release = Release::new(config, name, "")?;
    let default = release.default_version()?;
    if !noformat {
        println!("Installed versions for release {name:?}");
    }

    for version in release.list_versions()? {
        let installed = Release::load(config, name, &version)?;
        print_version(
            &installed.installed.spec.version,
            default.as_deref(),
            noformat,
        );
    }
    if !noformat {
        println!();
    }
    Ok(())
}

async fn list_github_versions(config: &Config, name: &str, args: &ListArgs) -> Result<()> {
    let release = Release::new(config, name, "")?;
    let default = release.default_version()?;
    let api_base = github_api_base(&release.reference)?;
    let client = reqwest::Client::new();
    let versions = crate::network::github_versions_at(
        &client,
        &api_base,
        &release.reference.spec.repo.owner,
        &release.reference.spec.repo.name,
        args.number,
    )
    .await?;

    if !args.noformat {
        println!("Available versions for release {name:?}");
    }
    for version in versions {
        print_version(&version, default.as_deref(), args.noformat);
    }
    if !args.noformat {
        println!();
    }
    Ok(())
}

fn print_version(version: &str, default: Option<&str>, noformat: bool) {
    if noformat {
        println!("{version}");
    } else if default == Some(version) {
        println!("√ {version}");
    } else {
        println!("» {version}");
    }
}

fn github_api_base(reference: &Reference) -> Result<String> {
    let url = reqwest::Url::parse(&reference.spec.file.url)
        .map_err(|error| Error::InvalidInput(format!("invalid release URL: {error}")))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(Error::InvalidInput(
            "release URL must use HTTP or HTTPS".to_owned(),
        ));
    }

    if url
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
    {
        let mut base = format!("{}://api.github.com", url.scheme());
        if let Some(port) = url.port() {
            base.push_str(&format!(":{port}"));
        }
        Ok(base)
    } else {
        Ok(url.origin().ascii_serialization())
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
    let had_previous = existing_references_dir(destination)?;
    let backup = transaction.join("previous");
    if had_previous {
        std::fs::rename(destination, &backup)?;
    }

    match std::fs::rename(staged, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            if had_previous && let Err(rollback) = std::fs::rename(&backup, destination) {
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
