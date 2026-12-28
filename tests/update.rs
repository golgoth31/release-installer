use std::ffi::OsString;
use std::path::PathBuf;

use clap::Parser;
use ri::cli::{Cli, Commands};

#[test]
fn force_flags_are_not_reexecuted() {
    let args = vec![
        OsString::from("ri"),
        OsString::from("update"),
        OsString::from("--force"),
        OsString::from("-f"),
        OsString::from("--path"),
        OsString::from("/tmp/bin"),
    ];

    let filtered = ri::update::reexec_args(&args);

    assert!(!filtered.contains(&OsString::from("--force")));
    assert!(!filtered.contains(&OsString::from("-f")));
    assert!(filtered.contains(&OsString::from("--path")));
    assert_eq!(
        filtered,
        vec![
            OsString::from("ri"),
            OsString::from("update"),
            OsString::from("--path"),
            OsString::from("/tmp/bin"),
        ]
    );
}

#[test]
fn update_cli_has_the_documented_defaults() {
    let cli = Cli::try_parse_from(["ri", "update"]).expect("update should parse");

    match cli.command {
        Commands::Update(args) => {
            assert_eq!(args.path, PathBuf::from("~/bin"));
            assert!(!args.force);
        }
        other => panic!("expected update command, got {other:?}"),
    }
}

#[test]
fn update_cli_accepts_path_and_force_flags() {
    let cli = Cli::try_parse_from(["ri", "update", "-p", "/tmp/bin", "-f"])
        .expect("update flags should parse");

    match cli.command {
        Commands::Update(args) => {
            assert_eq!(args.path, PathBuf::from("/tmp/bin"));
            assert!(args.force);
        }
        other => panic!("expected update command, got {other:?}"),
    }
}
