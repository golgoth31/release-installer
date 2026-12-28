use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};
use ri::archive::{extract_archive, extract_pkg_file};

const REGULAR_FILE: u32 = 0o100644;
const DIRECTORY: u32 = 0o040755;

#[derive(Clone, Copy)]
struct OdcEntry<'a> {
    name: &'a str,
    content: &'a [u8],
    mode: u32,
}

fn octal(value: u64, width: usize) -> String {
    format!("{value:0width$o}", width = width)
}

fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn zlib_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn zip_symlink(name: &str, target: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().external_attributes(0o120777 << 16);
    writer.start_file(name, options).unwrap();
    writer.write_all(target).unwrap();
    writer.finish().unwrap().into_inner()
}

fn tar_gz_archive(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, content, entry_type) in entries {
        append_tar_entry(&mut builder, name, content, *entry_type);
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn append_tar_entry<W: Write>(
    builder: &mut tar::Builder<W>,
    name: &str,
    content: &[u8],
    entry_type: tar::EntryType,
) {
    assert!(name.len() <= 100);
    let mut header = tar::Header::new_gnu();
    header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
    header.set_entry_type(entry_type);
    header.set_mode(0o644);
    header.set_size(content.len() as u64);
    header.set_cksum();
    builder.append(&header, content).unwrap();
}

fn write_odc_entry_raw(
    buffer: &mut Vec<u8>,
    name: &[u8],
    content: &[u8],
    mode: u32,
    namesize_field: Option<&[u8]>,
    filesize_field: Option<&[u8]>,
) {
    let generated_namesize = octal(name.len() as u64, 6);
    let generated_filesize = octal(content.len() as u64, 11);
    let namesize = namesize_field.unwrap_or(generated_namesize.as_bytes());
    let filesize = filesize_field.unwrap_or(generated_filesize.as_bytes());
    assert_eq!(namesize.len(), 6);
    assert_eq!(filesize.len(), 11);

    let header_start = buffer.len();
    buffer.extend_from_slice(b"070707");
    buffer.extend_from_slice(octal(0, 6).as_bytes()); // device
    buffer.extend_from_slice(octal(0, 6).as_bytes()); // inode
    buffer.extend_from_slice(octal(u64::from(mode), 6).as_bytes());
    buffer.extend_from_slice(octal(0, 6).as_bytes()); // uid
    buffer.extend_from_slice(octal(0, 6).as_bytes()); // gid
    buffer.extend_from_slice(octal(1, 6).as_bytes()); // link count
    buffer.extend_from_slice(octal(0, 6).as_bytes()); // rdevice
    buffer.extend_from_slice(octal(0, 11).as_bytes()); // mtime
    buffer.extend_from_slice(namesize);
    buffer.extend_from_slice(filesize);
    assert_eq!(buffer.len() - header_start, 76);
    buffer.extend_from_slice(name);
    buffer.extend_from_slice(content);
}

fn write_odc_entry(buffer: &mut Vec<u8>, name: &str, content: &[u8], mode: u32) {
    let mut name_with_nul = name.as_bytes().to_vec();
    name_with_nul.push(0);
    write_odc_entry_raw(buffer, &name_with_nul, content, mode, None, None);
}

fn odc_cpio(entries: &[OdcEntry<'_>]) -> Vec<u8> {
    let mut buffer = Vec::new();
    for entry in entries {
        write_odc_entry(&mut buffer, entry.name, entry.content, entry.mode);
    }
    write_odc_entry(&mut buffer, "TRAILER!!!", b"", 0);
    buffer
}

fn xar_package(
    stored_payload: &[u8],
    offset: u64,
    length: u64,
    size: u64,
    encoding: &str,
) -> Vec<u8> {
    let toc = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <xar><toc><file id=\"1\"><data>\
         <encoding style=\"{encoding}\"/>\
         <length>{length}</length><offset>{offset}</offset><size>{size}</size>\
         </data><name>Payload</name><type>file</type></file></toc></xar>"
    );
    let compressed_toc = zlib_bytes(toc.as_bytes());
    let mut package = Vec::new();
    package.extend_from_slice(b"xar!");
    package.extend_from_slice(&28u16.to_be_bytes());
    package.extend_from_slice(&1u16.to_be_bytes());
    package.extend_from_slice(&(compressed_toc.len() as u64).to_be_bytes());
    package.extend_from_slice(&(toc.len() as u64).to_be_bytes());
    package.extend_from_slice(&0u32.to_be_bytes());
    package.extend_from_slice(&compressed_toc);
    package.extend_from_slice(stored_payload);
    package
}

fn go_style_package(cpio: &[u8]) -> Vec<u8> {
    let payload = gzip_bytes(cpio);
    xar_package(
        &payload,
        0,
        payload.len() as u64,
        payload.len() as u64,
        "application/octet-stream",
    )
}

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
    let payload = gzip_bytes(&cpio);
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
fn xar_payload_size_limit_is_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let declared_size = xara::DEFAULT_MAX_FILE_SIZE + 1;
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
            xara::DEFAULT_MAX_FILE_SIZE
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
