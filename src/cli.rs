use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "ri", about = "A tool to download and install binaries")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    Version,
}

pub fn run(cli: Cli) -> crate::Result<()> {
    match cli.command {
        Commands::Version => {
            let build = crate::build_info::BUILD;
            println!(
                "Version: {}\nBuild date: {}\nBuild by: {}",
                build.version, build.date, build.built_by
            );
            Ok(())
        }
    }
}
