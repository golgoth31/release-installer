use std::process::ExitCode;

use clap::Parser;
use tokio::signal::unix::{SignalKind, signal};

const INTERRUPTED: u8 = 130;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = ri::cli::Cli::parse();
    ri::logging::init(cli.debug);
    // Dropping the command at an await point removes its staging directories.
    let result = tokio::select! {
        result = ri::cli::run(cli) => result,
        interrupted = interruption() => match interrupted {
            Ok(()) => {
                eprintln!("interrupted");
                return ExitCode::from(INTERRUPTED);
            }
            Err(error) => Err(error.into()),
        },
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{}", error.report());
            ExitCode::FAILURE
        }
    }
}

async fn interruption() -> std::io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = interrupt.recv() => {}
        _ = terminate.recv() => {}
    }
    Ok(())
}
