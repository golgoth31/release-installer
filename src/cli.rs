use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand};
use walkdir::WalkDir;

use crate::config::Config;
use crate::definitions::definition_name;
use crate::platform::{host_arch, host_os};
use crate::release::Release;
use crate::update::LocalDefinitions;
use crate::{Error, Result};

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
    let output = crate::output::Output::stdout();
    let changes_files = !matches!(cli.command, Commands::List(_) | Commands::Version);
    let result = run_with_api_base_io(cli, crate::network::GITHUB_API_BASE, None, &output).await;
    // Buffered output is printed even when the command fails; the command error wins.
    let flushed = output.finish();
    result?;
    flushed.map_err(|error| {
        let error = Error::from(error);
        if changes_files {
            error.committed()
        } else {
            error
        }
    })
}

#[cfg(test)]
async fn run_with_api_base(
    cli: Cli,
    api_base: &str,
    isolated_home: Option<&Path>,
) -> Result<String> {
    let output = crate::output::Output::buffered(false, false);
    run_with_api_base_io(cli, api_base, isolated_home, &output).await?;
    Ok(output.contents())
}

async fn run_with_api_base_io(
    cli: Cli,
    api_base: &str,
    isolated_home: Option<&Path>,
    output: &crate::output::Output,
) -> Result<()> {
    if matches!(&cli.command, Commands::Version) {
        output.write(&version())?;
        return Ok(());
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
            init(&config, &home, default_file.as_deref(), output).await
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
            let progress = output.progress();
            let report = crate::install::install_with_report_with_progress(
                &mut release,
                &options,
                &home,
                Some(&progress),
                |event| {
                    match event {
                        crate::install::InstallEvent::Start(report) => {
                            output.write(&install_start_output(report))?
                        }
                        crate::install::InstallEvent::FileSaved(report) => {
                            output.write(&install_file_saved_output(report))?
                        }
                        crate::install::InstallEvent::LinkingDefault(report) => {
                            output.write(&install_default_link_output(report))?
                        }
                    }
                    Ok(())
                },
            )
            .await?;
            report_committed(output, &install_finish_output(&report))
        }
        Commands::Update(args) => {
            let options = crate::update::UpdateOptions {
                path: args.path.unwrap_or_else(|| config.binary.dir.clone()),
                force: args.force,
            };
            let client = crate::network::client()?;
            let args = crate::update::reexec_args(cli.config.as_deref(), cli.debug);
            output.write(&format!(
                "\n» Current ri version: {}\n",
                crate::build_info::BUILD.version
            ))?;
            let progress = output.progress();
            crate::update::update_with_progress(
                &client,
                &config,
                &options,
                &home,
                api_base,
                crate::update::UpdateHooks {
                    progress: Some(&progress),
                    on_event: |event: crate::update::UpdateEvent<'_>| match event {
                        crate::update::UpdateEvent::Updating { latest } => {
                            Ok(output.write(&format!(
                                "Updating ri binary from {} to {latest}\n",
                                crate::build_info::BUILD.version
                            ))?)
                        }
                        crate::update::UpdateEvent::UpToDate => Ok(output.write(
                            "No need to update ri binary\nUpdating reference definitions\n",
                        )?),
                        crate::update::UpdateEvent::DefinitionsUpdated => {
                            report_committed(output, "✓ Done\n")
                        }
                    },
                },
                |binary| {
                    // exec never returns, so this is the last chance to print buffered output.
                    if let Err(error) = output.finish() {
                        log::warn!("{error}");
                    }
                    crate::update::reexec(binary, &args)
                },
            )
            .await?;
            Ok(())
        }
        Commands::UpdateDefinitions => {
            let client = crate::network::client()?;
            output.write("Updating reference definitions\n")?;
            let progress = output.progress();
            crate::update::update_definitions_with_progress(
                &client,
                &config,
                LocalDefinitions::Discard,
                Some(&progress),
            )
            .await?;
            report_committed(output, "✓ Done\n")
        }
        Commands::Clean(args) => {
            let rendered = clean(&config, &args)?;
            report_committed(output, &rendered)
        }
        Commands::List(args) => {
            let rendered = list(&config, &args, api_base).await?;
            output.write(&rendered)?;
            Ok(())
        }
        Commands::Version => {
            output.write(&version())?;
            Ok(())
        }
    }
}

/// Reports a change that is already active: a failure here must not read as a failed operation.
fn report_committed(output: &crate::output::Output, text: &str) -> Result<()> {
    output
        .write(text)
        .map_err(|error| Error::from(error).committed())
}

fn install_start_output(report: &crate::install::InstallReport) -> String {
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
    }
    output
}

fn install_file_saved_output(report: &crate::install::InstallReport) -> String {
    format!("» File saved as: {}\n", report.binary_destination.display())
}

fn install_default_link_output(report: &crate::install::InstallReport) -> String {
    format!(
        "\n» Creating symlink: {}\n",
        report.link_destination.display()
    )
}

fn install_finish_output(report: &crate::install::InstallReport) -> String {
    let mut output = String::new();
    if report.default {
        output.push_str("\n✓ Done\n");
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
/// older versions. Keep `Version: <tag>` first and uncolored.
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

async fn init(
    config: &Config,
    home: &Path,
    default_file: Option<&Path>,
    output: &crate::output::Output,
) -> Result<()> {
    output.write("Initializing release-installer\n  Create Directory\n")?;
    if let Some(path) = default_file
        && !path.try_exists()?
    {
        Config::write_default(path, home)?;
    }
    std::fs::create_dir_all(&config.releases.dir)
        .map_err(|error| Error::Io(error).at(&config.releases.dir))?;
    output.write("✓ Done\n  Downloading references\n")?;
    let client = crate::network::client()?;
    let progress = output.progress();
    crate::update::update_definitions_with_progress(
        &client,
        config,
        LocalDefinitions::Keep,
        Some(&progress),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
    };

    use super::{
        Cli, Commands, InstallArgs, ListArgs, UpdateArgs, run_with_api_base, run_with_api_base_io,
    };
    use crate::config::Config;
    use crate::definitions::Reference;
    use crate::output::Output;

    struct TestContext {
        _temp: tempfile::TempDir,
        home: PathBuf,
        config_path: PathBuf,
        references_dir: PathBuf,
    }

    struct LinkObserver {
        link: PathBuf,
        buffer: Arc<Mutex<Vec<u8>>>,
        activated: Arc<Mutex<Option<bool>>>,
    }

    impl std::io::Write for LinkObserver {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.buffer.lock().unwrap().extend_from_slice(bytes);
            let buffer = self.buffer.lock().unwrap();
            let rendered = String::from_utf8_lossy(&buffer).into_owned();
            drop(buffer);
            let mut activated = self.activated.lock().unwrap();
            if activated.is_none() && rendered.contains("Creating symlink") {
                *activated = Some(self.link.symlink_metadata().is_ok());
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Accepts everything except writes that contain `needle`.
    struct FailOn(&'static str);

    impl std::io::Write for FailOn {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if String::from_utf8_lossy(bytes).contains(self.0) {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Serves a `hugo` release with its checksum, and returns how to install it.
    async fn serve_hugo(server: &httpmock::MockServer, context: &TestContext) -> InstallArgs {
        use sha2::{Digest, Sha256};

        let asset = "hugo_v1_linux_amd64";
        let checksum = format!("{}  {asset}\n", hex::encode(Sha256::digest(b"12345678")));
        for (path, body) in [
            (format!("/v1/{asset}"), "12345678".to_owned()),
            ("/v1/SHA256SUMS".to_owned(), checksum),
        ] {
            server
                .mock_async(|when, then| {
                    when.method(httpmock::Method::GET).path(path);
                    then.status(200).body(body);
                })
                .await;
        }
        context.write_reference("hugo", "gohugoio", "hugo");
        let reference_path = context.references_dir.join("hugo.yaml");
        let mut reference: Reference =
            serde_yaml::from_str(&std::fs::read_to_string(&reference_path).unwrap()).unwrap();
        reference.spec.file.url = format!("{}/{{{{ .Version }}}}", server.base_url());
        reference.spec.file.src = "hugo_{{ .Version }}_{{ .Os }}_{{ .Arch }}".to_owned();
        reference.spec.checksum.check = true;
        reference.spec.checksum.url = reference.spec.file.url.clone();
        reference.spec.checksum.file = "SHA256SUMS".to_owned();
        reference.spec.checksum.format = "sha256".to_owned();
        std::fs::write(reference_path, serde_yaml::to_string(&reference).unwrap()).unwrap();
        InstallArgs {
            release: "hugo".to_owned(),
            version: "v1".to_owned(),
            api_version: "install/v1".to_owned(),
            os: "linux".to_owned(),
            arch: "amd64".to_owned(),
            path: Some(context.home.join("bin")),
            default: false,
            force: false,
        }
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

        let output = run_with_api_base(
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

        let output = run_with_api_base(
            context.list_cli("empty", 5),
            &server.base_url(),
            Some(&context.home),
        )
        .await
        .unwrap();

        assert_eq!(output, "");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn init_renders_download_progress_on_terminal_output() {
        let server = httpmock::MockServer::start_async().await;
        let reference = include_bytes!("../tests/fixtures/reference.yaml");
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(reference.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "hugo.yaml", &reference[..])
            .unwrap();
        let archive = builder.into_inner().unwrap().finish().unwrap();
        let mock = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/releases/download/latest/ri-releases-definitions.tar.gz");
                then.status(200).body(archive);
            })
            .await;
        let context = TestContext::new();
        let mut config = Config::load(Some(&context.config_path), &context.home).unwrap();
        config.references.repo = server.base_url();
        std::fs::write(
            &context.config_path,
            serde_yaml::to_string(&config).unwrap(),
        )
        .unwrap();
        let cli = Cli {
            config: Some(context.config_path.clone()),
            debug: false,
            command: Commands::Init,
        };
        let output = Output::buffered(false, true);

        run_with_api_base_io(cli, &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap();

        let rendered = output.contents();
        assert!(rendered.contains("\r\u{1b}[K["), "{rendered:?}");
        assert!(rendered.contains("100.0%"), "{rendered:?}");
        assert!(rendered.contains("Downloading references"), "{rendered:?}");
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn install_renders_download_progress_on_terminal_output() {
        let server = httpmock::MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/v1/hugo_v1_linux_amd64");
                then.status(200).body("12345678");
            })
            .await;
        let context = TestContext::new();
        context.write_reference("hugo", "gohugoio", "hugo");
        let reference_path = context.references_dir.join("hugo.yaml");
        let mut reference: Reference =
            serde_yaml::from_str(&std::fs::read_to_string(&reference_path).unwrap()).unwrap();
        reference.spec.file.url = format!("{}/{{{{ .Version }}}}", server.base_url());
        reference.spec.checksum.check = false;
        std::fs::write(reference_path, serde_yaml::to_string(&reference).unwrap()).unwrap();
        let cli = Cli {
            config: Some(context.config_path.clone()),
            debug: false,
            command: Commands::Install(InstallArgs {
                release: "hugo".to_owned(),
                version: "v1".to_owned(),
                api_version: "install/v1".to_owned(),
                os: "linux".to_owned(),
                arch: "amd64".to_owned(),
                path: Some(context.home.join("bin")),
                default: false,
                force: false,
            }),
        };
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let activated = Arc::new(Mutex::new(None));
        let output = Output::with_writer(
            LinkObserver {
                link: context.home.join("bin/hugo"),
                buffer: Arc::clone(&buffer),
                activated: Arc::clone(&activated),
            },
            false,
            true,
        );

        run_with_api_base_io(cli, &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap();

        let rendered = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
        assert!(rendered.contains("\r\u{1b}[K["), "{rendered:?}");
        assert!(rendered.contains("100.0%"), "{rendered:?}");
        assert_eq!(*activated.lock().unwrap(), Some(false));
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn install_reports_each_step_in_order_and_again_on_reinstall() {
        let server = httpmock::MockServer::start_async().await;
        let context = TestContext::new();
        let mut args = serve_hugo(&server, &context).await;
        let cli = |args| Cli {
            config: Some(context.config_path.clone()),
            debug: false,
            command: Commands::Install(args),
        };

        let output = Output::buffered(false, true);
        run_with_api_base_io(cli(args), &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap();
        assert_in_order(
            &output.contents(),
            &[
                "Installing \"hugo\"",
                "Downloading files",
                "100.0%",
                "» File saved as:",
                "» Creating symlink:",
                "✓ Release installed",
            ],
        );
        // The archive and the checksum share one bar.
        assert_eq!(output.contents().matches("100.0%)\n").count(), 1);

        args = serve_hugo(&server, &context).await;
        args.default = true;
        let output = Output::buffered(false, true);
        run_with_api_base_io(cli(args), &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap();
        assert_in_order(
            &output.contents(),
            &[
                "already installed",
                "» Creating symlink:",
                "✓ Release installed",
            ],
        );
    }

    fn assert_in_order(rendered: &str, expected: &[&str]) {
        let mut rest = rendered;
        for text in expected {
            let at = rest.find(text);
            let at = at.unwrap_or_else(|| panic!("{text:?} missing or early: {rendered:?}"));
            rest = &rest[at + text.len()..];
        }
    }

    #[tokio::test]
    async fn output_failure_after_commit_reports_that_the_operation_completed() {
        let server = httpmock::MockServer::start_async().await;
        let context = TestContext::new();
        let cli = Cli {
            config: Some(context.config_path.clone()),
            debug: false,
            command: Commands::Install(serve_hugo(&server, &context).await),
        };
        let output = Output::with_writer(FailOn("Release installed"), false, false);

        let error = run_with_api_base_io(cli, &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap_err();

        assert!(matches!(error, crate::Error::Committed(_)), "{error:?}");
        assert!(context.home.join("bin/hugo").exists());
    }

    #[tokio::test]
    async fn update_writes_context_around_definition_progress() {
        let server = httpmock::MockServer::start_async().await;
        let latest = crate::build_info::BUILD.version;
        let releases = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/repos/golgoth31/release-installer/releases")
                    .query_param("per_page", "1");
                then.status(200)
                    .json_body(serde_json::json!([{ "tag_name": latest }]));
            })
            .await;
        let reference = include_bytes!("../tests/fixtures/reference.yaml");
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(reference.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "hugo.yaml", &reference[..])
            .unwrap();
        let archive = builder.into_inner().unwrap().finish().unwrap();
        let download = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/releases/download/latest/ri-releases-definitions.tar.gz");
                then.status(200).body(archive);
            })
            .await;
        let context = TestContext::new();
        let mut config = Config::load(Some(&context.config_path), &context.home).unwrap();
        config.references.repo = server.base_url();
        std::fs::write(
            &context.config_path,
            serde_yaml::to_string(&config).unwrap(),
        )
        .unwrap();
        let cli = Cli {
            config: Some(context.config_path.clone()),
            debug: false,
            command: Commands::Update(UpdateArgs {
                path: Some(context.home.join("bin")),
                force: false,
            }),
        };
        let output = Output::buffered(false, true);

        run_with_api_base_io(cli, &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap();

        let rendered = output.contents();
        let progress = rendered.find("\r\u{1b}[K[").unwrap();
        let definitions = rendered.find("Updating reference definitions").unwrap();
        assert!(definitions < progress, "{rendered:?}");
        assert!(rendered.contains("Current ri version"), "{rendered:?}");
        assert!(rendered.ends_with("✓ Done\n"), "{rendered:?}");

        let cli = Cli {
            config: Some(context.config_path.clone()),
            debug: false,
            command: Commands::UpdateDefinitions,
        };
        let output = Output::buffered(false, true);
        run_with_api_base_io(cli, &server.base_url(), Some(&context.home), &output)
            .await
            .unwrap();
        assert_in_order(
            &output.contents(),
            &["Updating reference definitions", "100.0%", "✓ Done"],
        );
        releases.assert_async().await;
        assert_eq!(download.calls_async().await, 2);
    }
}
