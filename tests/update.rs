use std::path::{Path, PathBuf};

use clap::Parser;
use ri::cli::{Cli, Commands};
use ri::update::reexec_args;

#[test]
fn reexec_only_refreshes_definitions_and_keeps_global_options() {
    assert_eq!(reexec_args(None, false), ["update-definitions"]);

    let args = reexec_args(Some(Path::new("/tmp/custom.yaml")), true);
    assert_eq!(
        args,
        [
            "--config",
            "/tmp/custom.yaml",
            "--debug",
            "update-definitions"
        ]
    );
    let cli =
        Cli::try_parse_from([std::ffi::OsString::from("ri")].into_iter().chain(args)).unwrap();
    assert!(matches!(cli.command, Commands::UpdateDefinitions));
    assert_eq!(cli.config, Some(PathBuf::from("/tmp/custom.yaml")));
    assert!(cli.debug);
}

#[test]
fn update_options_are_parsed() {
    for (args, force, path) in [
        (&["ri", "update"][..], false, None),
        (
            &["ri", "update", "-p", "/tmp/bin", "-f"],
            true,
            Some("/tmp/bin"),
        ),
        (
            &["ri", "update", "--force", "--path", "/tmp/bin"],
            true,
            Some("/tmp/bin"),
        ),
        (&["ri", "update", "-pf"], false, Some("f")),
        (&["ri", "update", "-fp/tmp/bin"], true, Some("/tmp/bin")),
    ] {
        let Commands::Update(update) = Cli::try_parse_from(args).unwrap().command else {
            panic!("expected the update command for {args:?}");
        };
        assert_eq!(update.force, force, "{args:?}");
        // Without --path, the configuration provides the default.
        assert_eq!(update.path, path.map(PathBuf::from), "{args:?}");
    }
}
