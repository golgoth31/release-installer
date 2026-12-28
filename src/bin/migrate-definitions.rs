use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(about = "Convert a release-installer definition from JSON to YAML")]
struct Arguments {
    input: PathBuf,
    output: PathBuf,
}

fn main() -> ExitCode {
    let arguments = Arguments::parse();
    match ri::definitions::migrate_json_to_yaml(&arguments.input, &arguments.output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("migrate-definitions: {error}");
            ExitCode::FAILURE
        }
    }
}
