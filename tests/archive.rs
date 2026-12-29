mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::archives::*;
use ri::archive::{extract_archive, extract_pkg_file};

fn write_fixture(directory: &Path, name: &str, contents: &[u8]) -> std::path::PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, contents).unwrap();
    path
}

#[test]
fn zip_extracts_the_file_at_the_exact_path() {
    let dir = tempfile::tempdir().unwrap();
    let archive = write_fixture(
        dir.path(),
        "hugo.zip",
        &zip_archive(&[
            ("nested/hugo", b"zip-binary"),
            ("completions/hugo", b"completion"),
        ]),
    );
    let destination = dir.path().join("output/hugo");

    extract_archive(&archive, "nested/hugo", &destination).unwrap();

    assert_eq!(std::fs::read(destination).unwrap(), b"zip-binary");
}

#[test]
fn tar_gz_extracts_the_file_at_the_exact_path() {
    let dir = tempfile::tempdir().unwrap();
    let archive = write_fixture(
        dir.path(),
        "hugo.tar.gz",
        &tar_gz_archive(&[
            ("nested/hugo", b"tar-binary", tar::EntryType::Regular),
            ("completions/hugo", b"completion", tar::EntryType::Regular),
        ]),
    );
    let destination = dir.path().join("output/hugo");

    extract_archive(&archive, "nested/hugo", &destination).unwrap();

    assert_eq!(std::fs::read(destination).unwrap(), b"tar-binary");
}

#[test]
fn zip_and_tar_stream_large_selected_files_to_nested_executable_destinations() {
    let contents: Vec<u8> = (0..2 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect();
    let archives = [
        (
            "large.zip",
            zip_archive(&[("nested/hugo", contents.as_slice())]),
        ),
        (
            "large.tar.gz",
            tar_gz_archive(&[("nested/hugo", contents.as_slice(), tar::EntryType::Regular)]),
        ),
    ];

    for (name, bytes) in archives {
        let dir = tempfile::tempdir().unwrap();
        let archive = write_fixture(dir.path(), name, &bytes);
        let destination = dir.path().join("missing/parents/hugo");

        extract_archive(&archive, "nested/hugo", &destination).unwrap();

        assert_eq!(std::fs::read(&destination).unwrap(), contents);
        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750,
            "unexpected extraction mode for {name}"
        );
    }
}

#[test]
fn unrelated_entries_are_not_staged() {
    for (name, bytes, expected) in [
        (
            "staging.zip",
            zip_archive(&[
                ("nested/hugo", b"zip-binary"),
                ("blocked", b"regular-file"),
                ("blocked/child", b"would-require-a-directory"),
            ]),
            &b"zip-binary"[..],
        ),
        (
            "staging.tar.gz",
            tar_gz_archive(&[
                ("nested/hugo", b"tar-binary", tar::EntryType::Regular),
                ("blocked", b"regular-file", tar::EntryType::Regular),
                (
                    "blocked/child",
                    b"would-require-a-directory",
                    tar::EntryType::Regular,
                ),
            ]),
            &b"tar-binary"[..],
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = write_fixture(dir.path(), name, &bytes);
        let destination = dir.path().join("hugo");

        extract_archive(&archive, "nested/hugo", &destination)
            .unwrap_or_else(|error| panic!("unrelated entry was staged from {name}: {error}"));

        assert_eq!(std::fs::read(destination).unwrap(), expected);
    }
}

#[test]
fn the_last_of_several_entries_with_the_same_path_wins() {
    let dir = tempfile::tempdir().unwrap();
    let entries = [
        (
            "hugo",
            b"first and longer".as_slice(),
            tar::EntryType::Regular,
        ),
        ("./hugo", b"last", tar::EntryType::Regular),
    ];
    let archive = write_fixture(dir.path(), "hugo.tar.gz", &tar_gz_archive(&entries));
    let destination = dir.path().join("hugo");

    extract_archive(&archive, "hugo", &destination).unwrap();

    assert_eq!(std::fs::read(destination).unwrap(), b"last");
}

#[test]
fn archive_missing_binary_returns_an_error_without_a_destination() {
    for (name, bytes) in [
        ("missing.zip", zip_archive(&[("other", b"x")])),
        (
            "missing.tar.gz",
            tar_gz_archive(&[("other", b"x", tar::EntryType::Regular)]),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = write_fixture(dir.path(), name, &bytes);
        let destination = dir.path().join("hugo");

        assert!(extract_archive(&archive, "hugo", &destination).is_err());
        assert!(!destination.exists());
    }
}

#[test]
fn archive_rejects_parent_components() {
    for (name, bytes) in [
        ("parent.zip", zip_archive(&[("../escape", b"bad")])),
        (
            "parent.tar.gz",
            tar_gz_archive(&[("../escape", b"bad", tar::EntryType::Regular)]),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = write_fixture(dir.path(), name, &bytes);
        let destination = dir.path().join("hugo");

        assert!(extract_archive(&archive, "escape", &destination).is_err());
        assert!(!destination.exists());
    }
}

#[test]
fn archive_rejects_absolute_paths() {
    for (name, bytes) in [
        ("absolute.zip", zip_archive(&[("/escape", b"bad")])),
        (
            "absolute.tar.gz",
            tar_gz_archive(&[("/escape", b"bad", tar::EntryType::Regular)]),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = write_fixture(dir.path(), name, &bytes);
        let destination = dir.path().join("hugo");

        assert!(extract_archive(&archive, "escape", &destination).is_err());
        assert!(!destination.exists());
    }
}

#[test]
fn archives_do_not_select_symbolic_links() {
    for (name, bytes) in [
        ("link.zip", zip_symlink("hugo", b"target")),
        (
            "link.tar.gz",
            tar_gz_archive(&[("hugo", b"", tar::EntryType::Symlink)]),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let archive = write_fixture(dir.path(), name, &bytes);
        let destination = dir.path().join("hugo");

        assert!(
            extract_archive(&archive, "hugo", &destination).is_err(),
            "symbolic link was selected from {name}"
        );
        assert!(!destination.exists());
    }
}

#[test]
fn malformed_archive_preserves_an_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let archive = write_fixture(dir.path(), "bad.zip", b"not a zip archive");
    let destination = dir.path().join("hugo");
    std::fs::write(&destination, b"known-good-binary").unwrap();

    assert!(extract_archive(&archive, "hugo", &destination).is_err());
    assert_eq!(std::fs::read(destination).unwrap(), b"known-good-binary");
}

#[test]
fn late_malformed_entry_preserves_an_existing_destination() {
    let dir = tempfile::tempdir().unwrap();
    let archive = write_fixture(
        dir.path(),
        "late-bad.tar.gz",
        &tar_gz_archive(&[
            ("nested/hugo", b"new-binary", tar::EntryType::Regular),
            ("../escape", b"bad", tar::EntryType::Regular),
        ]),
    );
    let destination = dir.path().join("hugo");
    std::fs::write(&destination, b"known-good-binary").unwrap();

    assert!(extract_archive(&archive, "hugo", &destination).is_err());
    assert_eq!(std::fs::read(destination).unwrap(), b"known-good-binary");
    assert!(!dir.path().join("escape").exists());
}

#[test]
fn package_extracts_a_regular_nested_binary_after_a_zero_length_entry() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[
        OdcEntry {
            name: "empty",
            content: b"",
            mode: REGULAR_FILE,
        },
        OdcEntry {
            name: "./bin/hugo",
            content: b"pkg-binary",
            mode: REGULAR_FILE,
        },
    ]);
    let package = write_fixture(dir.path(), "hugo.pkg", &go_style_package(&cpio));
    let destination = dir.path().join("hugo");

    extract_pkg_file(&package, "hugo", &destination).unwrap();

    assert_eq!(std::fs::read(destination).unwrap(), b"pkg-binary");
}

#[test]
fn package_extracts_an_uncompressed_odc_payload() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "hugo",
        content: b"raw-pkg-binary",
        mode: REGULAR_FILE,
    }]);
    let package = write_fixture(
        dir.path(),
        "hugo.pkg",
        &xar_package(
            &cpio,
            0,
            cpio.len() as u64,
            cpio.len() as u64,
            "application/octet-stream",
        ),
    );
    let destination = dir.path().join("hugo");

    extract_pkg_file(&package, "hugo", &destination).unwrap();

    assert_eq!(std::fs::read(destination).unwrap(), b"raw-pkg-binary");
}

#[test]
fn package_accepts_xar_gzip_payload_encoding() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "hugo",
        content: b"xar-gzip-binary",
        mode: REGULAR_FILE,
    }]);
    // `xar` itself writes a zlib stream under this encoding name.
    for payload in [gzip_bytes(&cpio), zlib_bytes(&cpio)] {
        let package = write_fixture(
            dir.path(),
            "hugo.pkg",
            &xar_package(
                &payload,
                0,
                payload.len() as u64,
                cpio.len() as u64,
                "application/x-gzip",
            ),
        );
        let destination = dir.path().join("hugo");

        extract_pkg_file(&package, "hugo", &destination).unwrap();

        assert_eq!(std::fs::read(destination).unwrap(), b"xar-gzip-binary");
    }
}

/// The table of contents of the published Hugo packages, reduced to the parts that matter:
/// every file repeats its `<name>`, and extended attributes have a `<name>` and data of their own.
#[test]
fn package_accepts_repeated_names_and_extended_attributes() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "./hugo",
        content: b"signed-pkg-binary",
        mode: REGULAR_FILE,
    }]);
    let payload = gzip_bytes(&cpio);
    let length = payload.len();
    let toc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xar>
 <toc>
  <checksum style="sha1"><offset>0</offset><size>20</size></checksum>
  <file id="3">
   <data>
    <length>1</length><offset>0</offset><size>1</size>
    <encoding style="application/x-gzip"/>
   </data>
   <type>file</type>
   <name>PackageInfo</name>
   <name>PackageInfo</name>
  </file>
  <file id="2">
   <data>
    <length>{length}</length>
    <encoding style="application/octet-stream"/>
    <offset>0</offset>
    <size>{length}</size>
   </data>
   <ea id="0">
    <length>11</length>
    <encoding style="application/x-gzip"/>
    <offset>999</offset>
    <size>11</size>
    <name>com.apple.provenance</name>
   </ea>
   <type>file</type>
   <name>Payload</name>
   <name>Payload</name>
  </file>
 </toc>
</xar>"#
    );
    let package = write_fixture(dir.path(), "hugo.pkg", &xar_with_toc(&toc, &payload));
    let destination = dir.path().join("hugo");

    extract_pkg_file(&package, "hugo", &destination).unwrap();

    assert_eq!(std::fs::read(destination).unwrap(), b"signed-pkg-binary");
}

#[test]
fn package_missing_binary_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "other",
        content: b"x",
        mode: REGULAR_FILE,
    }]);
    let package = write_fixture(dir.path(), "hugo.pkg", &go_style_package(&cpio));
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn package_does_not_select_a_non_regular_file() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "hugo",
        content: b"directory-data",
        mode: DIRECTORY,
    }]);
    let package = write_fixture(dir.path(), "hugo.pkg", &go_style_package(&cpio));
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn truncated_package_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("bad.pkg");
    std::fs::write(&package, b"xar!\0").unwrap();
    let destination = dir.path().join("hugo");

    assert!(ri::archive::extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn truncated_cpio_header_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let package = write_fixture(dir.path(), "bad.pkg", &go_style_package(b"070707\0"));
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn overflowing_xar_offset_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "hugo",
        content: b"x",
        mode: REGULAR_FILE,
    }]);
    let payload = gzip_bytes(&cpio);
    let package = write_fixture(
        dir.path(),
        "bad.pkg",
        &xar_package(
            &payload,
            u64::MAX,
            payload.len() as u64,
            payload.len() as u64,
            "application/octet-stream",
        ),
    );
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn payload_with_a_wrong_declared_size_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let cpio = odc_cpio(&[OdcEntry {
        name: "hugo",
        content: b"x",
        mode: REGULAR_FILE,
    }]);
    let destination = dir.path().join("hugo");

    for size in [cpio.len() - 1, cpio.len() + 1] {
        let contents = xar_package(
            &cpio,
            0,
            cpio.len() as u64,
            size as u64,
            "application/octet-stream",
        );
        let package = write_fixture(dir.path(), "bad.pkg", &contents);

        let error = extract_pkg_file(&package, "hugo", &destination).unwrap_err();

        assert!(error.to_string().contains("declared size"), "{error}");
        assert!(!destination.exists());
    }
}

#[test]
fn xar_payload_size_limit_is_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let declared_size = ri::xar::MAX_FILE_SIZE + 1;
    let package = write_fixture(
        dir.path(),
        "bad.pkg",
        &xar_package(b"", 0, 0, declared_size, "application/x-gzip"),
    );
    let destination = dir.path().join("hugo");

    let error = extract_pkg_file(&package, "hugo", &destination).unwrap_err();
    let message = match error {
        ri::Error::Archive(message) => message,
        other => panic!("expected archive error, got {other}"),
    };
    assert_eq!(
        message,
        format!(
            "entry declares {declared_size} uncompressed bytes, over the limit of {}",
            ri::xar::MAX_FILE_SIZE
        )
    );
    assert!(!destination.exists());
}

#[test]
fn negative_octal_field_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut cpio = Vec::new();
    write_odc_entry_raw(
        &mut cpio,
        b"hugo\0",
        b"x",
        REGULAR_FILE,
        None,
        Some(b"-0000000001"),
    );
    write_odc_entry(&mut cpio, "TRAILER!!!", b"", 0);
    let package = write_fixture(dir.path(), "bad.pkg", &go_style_package(&cpio));
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn invalid_octal_field_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut cpio = Vec::new();
    write_odc_entry_raw(
        &mut cpio,
        b"hugo\0",
        b"x",
        REGULAR_FILE,
        None,
        Some(b"0000000000x"),
    );
    write_odc_entry(&mut cpio, "TRAILER!!!", b"", 0);
    let package = write_fixture(dir.path(), "bad.pkg", &go_style_package(&cpio));
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}

#[test]
fn zero_namesize_cpio_entry_returns_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut cpio = Vec::new();
    write_odc_entry_raw(
        &mut cpio,
        b"",
        b"",
        REGULAR_FILE,
        Some(b"000000"),
        Some(b"00000000000"),
    );
    write_odc_entry(&mut cpio, "TRAILER!!!", b"", 0);
    let package = write_fixture(dir.path(), "bad.pkg", &go_style_package(&cpio));
    let destination = dir.path().join("hugo");

    assert!(extract_pkg_file(&package, "hugo", &destination).is_err());
    assert!(!destination.exists());
}
