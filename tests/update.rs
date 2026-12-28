use std::ffi::OsString;
use std::path::PathBuf;

use clap::Parser;
use ri::cli::{Cli, Commands};

fn parse_update(args: &[OsString]) -> (bool, PathBuf, bool) {
    let cli = Cli::try_parse_from(args).unwrap_or_else(|error| {
        panic!(
            "failed to parse {:?}: {error}",
            args.iter()
                .map(|arg| arg.to_string_lossy())
                .collect::<Vec<_>>()
        )
    });
    let debug = cli.debug;
    match cli.command {
        Commands::Update(update) => (
            update.force,
            update.path.unwrap_or_else(|| PathBuf::from("~/bin")),
            debug,
        ),
        other => panic!("expected update command, got {other:?}"),
    }
}

#[test]
fn self_update_reexec_is_definitions_only_and_drops_force() {
    let args = vec![
        OsString::from("ri"),
        OsString::from("update"),
        OsString::from("--force"),
        OsString::from("-f"),
        OsString::from("--path"),
        OsString::from("/tmp/bin"),
    ];

    let filtered = ri::update::reexec_args(&args);

    assert_eq!(
        filtered,
        vec![OsString::from("ri"), OsString::from("update-definitions")]
    );
}

#[test]
fn definitions_only_reexec_preserves_config_and_debug() {
    let args = vec![
        OsString::from("ri"),
        OsString::from("--config"),
        OsString::from("/tmp/custom.yaml"),
        OsString::from("--debug"),
        OsString::from("update"),
        OsString::from("--force"),
    ];

    let filtered = ri::update::reexec_args(&args);

    assert_eq!(
        filtered,
        vec![
            OsString::from("ri"),
            OsString::from("--config"),
            OsString::from("/tmp/custom.yaml"),
            OsString::from("--debug"),
            OsString::from("update-definitions"),
        ]
    );
    assert!(Cli::try_parse_from(&filtered).is_ok());
}

#[test]
fn reexec_filter_preserves_clap_option_semantics() {
    let cases = vec![
        (vec!["ri", "update", "-pf", "--debug"], false, "f"),
        (vec!["ri", "update", "-pf", "-f", "--debug"], true, "f"),
        (
            vec!["ri", "update", "-fp", "/tmp/bin", "--debug"],
            true,
            "/tmp/bin",
        ),
        (
            vec!["ri", "update", "-fp/tmp/bin", "--debug"],
            true,
            "/tmp/bin",
        ),
        (vec!["ri", "update", "-p/tmp/foo", "-f"], true, "/tmp/foo"),
        (vec!["ri", "update", "-p/tmp/foo"], false, "/tmp/foo"),
        (
            vec!["ri", "update", "--force", "--path", "/tmp/bin"],
            true,
            "/tmp/bin",
        ),
        (
            vec!["ri", "update", "-f", "-p", "/tmp/bin"],
            true,
            "/tmp/bin",
        ),
    ];

    for (args, expected_force, expected_path) in cases {
        let args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
        let (original_force, original_path, original_debug) = parse_update(&args);
        assert_eq!(original_force, expected_force);
        assert_eq!(original_path, PathBuf::from(expected_path));

        let filtered = ri::update::reexec_args(&args);
        assert_eq!(filtered.last(), Some(&OsString::from("update-definitions")));
        assert!(!filtered.contains(&OsString::from("--force")));
        assert!(!filtered.contains(&OsString::from("-f")));
        assert!(!filtered.contains(&OsString::from("--path")));
        assert_eq!(
            filtered.contains(&OsString::from("--debug")),
            original_debug
        );
        assert!(Cli::try_parse_from(&filtered).is_ok(), "{filtered:?}");
    }
}

#[test]
fn attached_path_containing_f_is_not_treated_as_a_force_cluster() {
    let args = vec![
        OsString::from("ri"),
        OsString::from("update"),
        OsString::from("-p/tmp/foo"),
        OsString::from("-f"),
    ];

    let filtered = ri::update::reexec_args(&args);

    assert_eq!(
        filtered,
        vec![OsString::from("ri"), OsString::from("update-definitions")]
    );
}

#[test]
fn definitions_only_command_is_accepted_for_one_shot_reexec() {
    assert!(Cli::try_parse_from(["ri", "update-definitions"]).is_ok());
}

#[test]
fn update_cli_has_the_documented_defaults() {
    let cli = Cli::try_parse_from(["ri", "update"]).expect("update should parse");

    match cli.command {
        Commands::Update(args) => {
            assert_eq!(args.path, None, "the configuration provides the default");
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
            assert_eq!(args.path, Some(PathBuf::from("/tmp/bin")));
            assert!(args.force);
        }
        other => panic!("expected update command, got {other:?}"),
    }
}
