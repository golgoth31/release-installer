use clap::Parser;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = ri::cli::Cli::parse();
    match ri::cli::run(cli).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
