use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::definition_name;
use crate::platform::{host_arch, host_os};
use crate::release::Release;
use crate::update::LocalDefinitions;
use crate::{Error, Result};

const GITHUB_API_BASE: &str = "https://api.github.com";
const DEFINITIONS_UPDATED: &str = "Updating reference definitions\n✓ Done\n";

#[derive(Debug, Parser)]
#[command(name = "ri", about = "A tool to download and install binaries")]
pub struct Cli {
    /// Configuration file [default: ~/.release-installer/release-installer.yaml]
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// Print diagnostics to stderr
    #[arg(long, global = true)]
    pub debug: bool,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Download the published release definitions
    Init,
    /// Install a release version
    Install(InstallArgs),
    /// Update ri itself and refresh the release definitions
    Update(UpdateArgs),
    // An older ri runs this command in the version it has just installed. Do not rename it.
    #[command(hide = true)]
    UpdateDefinitions,
    /// Remove installed versions of a release
    #[command(visible_alias = "remove")]
    Clean(CleanArgs),
    /// List releases, or the versions of one release
    List(ListArgs),
    /// Print version and build information
    Version,
}

#[derive(Debug, Args)]
pub struct InstallArgs {
    /// Release to install, as shown by `ri list`
    #[arg(value_name = "RELEASE")]
    pub release: String,
    /// Upstream version to install
    #[arg(short = 'v', long)]
    pub version: String,
    /// API version written to the installed manifest
    #[arg(long = "apiVersion", default_value = "install/v1")]
    pub api_version: String,
    /// Target operating system: linux, darwin or windows [default: this host]
    #[arg(short = 'o', long, default_value_t = host_os(), hide_default_value = true)]
    pub os: String,
    /// Target architecture: amd64, arm64, arm or 386 [default: this host]
    #[arg(short = 'a', long, default_value_t = host_arch(), hide_default_value = true)]
    pub arch: String,
    /// Install directory [default: binary.dir from the configuration, or ~/bin]
    #[arg(short = 'p', long)]
    pub path: Option<PathBuf>,
    /// Make this the default version; the first installed version always is
    #[arg(short = 'd', long)]
    pub default: bool,
    /// Reinstall even if this version is already installed
    #[arg(short = 'f', long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Directory of the ri binary [default: binary.dir from the configuration, or ~/bin]
    #[arg(short = 'p', long)]
    pub path: Option<PathBuf>,
    /// Reinstall ri even if it is up to date
    #[arg(short = 'f', long)]
    pub force: bool,
}

#[derive(Debug, Args)]
pub struct ListArgs {
    /// List the versions of this release instead of all releases
    #[arg(value_name = "RELEASE")]
    pub release: Option<String>,
    /// Show only what is installed
    #[arg(short = 'i', long)]
    pub installed: bool,
    /// Number of upstream versions to show
    #[arg(short = 'n', long, default_value_t = 5)]
    pub number: usize,
    /// Plain output without headings or symbols
    #[arg(long)]
    pub noformat: bool,
}

#[derive(Debug, clap::Args)]
pub struct CleanArgs {
    /// Release to clean
    pub release: String,
    /// Remove only this version
    #[arg(short, long)]
    pub version: Option<String>,
    /// Also remove the default version, its link and its marker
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
        Commands::Init => {
            let default_file = cli.config.is_none().then(|| Config::default_file(&home));
            init(&config, &home, default_file.as_deref()).await
        }
        Commands::Install(args) => {
            if args.version.trim().is_empty() {
                return Err(Error::InvalidInput("version must not be empty".to_owned()));
            }
            let mut release = Release::new(&config, &args.release, &args.version)?;
            release.installed.api_version = args.api_version;
            let options = crate::install::InstallOptions {
                os: args.os,
                arch: args.arch,
                path: args.path.unwrap_or_else(|| config.binary.dir.clone()),
                default: args.default,
                force: args.force,
            };
            let report = crate::install::install_with_report(&mut release, &options, &home).await?;
            Ok(install_output(&report))
        }
        Commands::Update(args) => {
            let options = crate::update::UpdateOptions {
                path: args.path.unwrap_or_else(|| config.binary.dir.clone()),
                force: args.force,
            };
            let client = crate::network::client()?;
            crate::update::update(&client, &config, &options, &home).await?;
            Ok(format!(
                "\n» Current ri version: {}\nNo need to update ri binary\n{DEFINITIONS_UPDATED}",
                crate::build_info::BUILD.version
            ))
        }
        Commands::UpdateDefinitions => {
            let client = crate::network::client()?;
            crate::update::update_definitions(&client, &config, LocalDefinitions::Discard).await?;
            Ok(DEFINITIONS_UPDATED.to_owned())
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
        } else {
            output.push_str("⚠ Checksum verification disabled by the definition\n");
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
    if let Some(version) = &args.version {
        let release = Release::new(config, &args.release, version)?;
        crate::remove::remove(&release, args.purge)?;
        return Ok(format!(
            "Cleaning version {version:?} from release {:?}\n✓ Done\n",
            args.release
        ));
    }

    let release = Release::new(config, &args.release, "")?;
    let default = release.default_version()?;
    let versions = release.list_versions()?;
    let kept = |version: &String| !args.purge && default.as_ref() == Some(version);
    let removed = versions
        .iter()
        .filter(|version| !kept(version))
        .map(|version| Release::new(config, &args.release, version))
        .collect::<Result<Vec<_>>>()?;
    crate::remove::remove_all(&removed, args.purge)?;

    let mut output = format!("Cleaning {:?}\n", args.release);
    if versions.is_empty() {
        output.push_str("» No installed versions\n");
    }
    for version in &versions {
        output.push_str(&format!("» Remove files for version {version}\n"));
        output.push_str(if kept(version) {
            "⚠ Not deleted as default version\n"
        } else {
            "✓ Done\n"
        });
    }
    Ok(output)
}

/// `update` reads the first line of this output from a newly downloaded ri, including from
/// older versions. Keep `Version: <tag>` first.
fn version() -> String {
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

    let names = local_definition_names(config)?;
    if names.is_empty() && !args.noformat {
        output.push_str("No definitions found; run `ri init` to download them\n");
    }
    for name in names {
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

fn local_definition_names(config: &Config) -> Result<Vec<String>> {
    if !config.references.dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut names = Vec::new();
    for entry in WalkDir::new(&config.references.dir).max_depth(1) {
        let entry = entry.map_err(|error| Error::InvalidInput(error.to_string()))?;
        if entry.file_type().is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "yaml")
        {
            names.push(definition_name(entry.path())?.to_owned());
        }
    }
    names.sort();
    Ok(names)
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

async fn init(config: &Config, home: &Path, default_file: Option<&Path>) -> Result<String> {
    if let Some(path) = default_file
        && !path.try_exists()?
    {
        Config::write_default(path, home)?;
    }
    std::fs::create_dir_all(&config.releases.dir)
        .map_err(|error| Error::Io(error).at(&config.releases.dir))?;
    let client = crate::network::client()?;
    crate::update::update_definitions(&client, config, LocalDefinitions::Keep).await?;
    Ok(
        "Initializing release-installer\n  Create Directory\n✓ Done\n  Downloading references\n"
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{Cli, Commands, ListArgs, run_with_api_base_inner};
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
}
