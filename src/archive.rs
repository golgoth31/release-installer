use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;

use crate::{Error, Result, fsutil};

const BINARY_MODE: u32 = 0o750;
const ODC_HEADER_SIZE: u64 = 76;
const ODC_MAGIC: &[u8; 6] = b"070707";
const ODC_TRAILER: &[u8] = b"TRAILER!!!";
const UNIX_FILE_TYPE_MASK: u32 = 0o170000;
const UNIX_REGULAR_FILE: u32 = 0o100000;

/// Extracts the regular file at the exact path `member` from a ZIP or TAR.GZ archive.
///
/// Archives often hold several files with the same name, such as a binary and its shell
/// completion. If `member` itself occurs twice, the last entry wins, as when unpacking.
pub fn extract_archive(archive: &Path, member: impl AsRef<Path>, destination: &Path) -> Result<()> {
    let member = normalized(member.as_ref());
    let mut file = File::open(archive)?;
    let mut magic = [0_u8; 4];
    let mut magic_len = 0;
    while magic_len < magic.len() {
        let read = file.read(&mut magic[magic_len..])?;
        if read == 0 {
            break;
        }
        magic_len += read;
    }
    file.rewind()?;

    let is_zip = magic_len == magic.len()
        && (magic.starts_with(b"PK\x03\x04")
            || magic.starts_with(b"PK\x05\x06")
            || magic.starts_with(b"PK\x07\x08"));
    let is_gzip = magic_len >= 2 && magic.starts_with(&[0x1f, 0x8b]);

    if is_zip {
        extract_zip(file, &member, destination)
    } else if is_gzip {
        extract_tar_gz(file, &member, destination)
    } else {
        Err(Error::Archive("unsupported archive format".to_owned()))
    }
}

/// Extracts a regular file from the ODC CPIO Payload of a macOS package.
///
/// Unlike archives, packages are searched by basename and the first match wins: definitions
/// do not know the install location inside a package.
pub fn extract_pkg_file(package: &Path, file_name: &str, destination: &Path) -> Result<()> {
    let file = File::open(package)?;
    let mut xar = xara::XarArchive::open(file).map_err(archive_error)?;
    xar.set_max_file_size(Some(xara::DEFAULT_MAX_FILE_SIZE));

    let payload_metadata = xar
        .files()
        .iter()
        .find(|file| file.name == "Payload")
        .cloned()
        .ok_or_else(|| Error::Archive("missing XAR Payload".to_owned()))?;
    if payload_metadata.file_type != xara::XarFileType::File {
        return Err(Error::Archive(
            "XAR Payload is not a regular file".to_owned(),
        ));
    }

    let payload = xar.read_file(&payload_metadata).map_err(archive_error)?;
    let payload = decode_payload(payload)?;
    let content = find_cpio_file(&payload, file_name)?;
    fsutil::atomic_write(destination, &payload[content], BINARY_MODE)
}

fn extract_zip(file: File, member: &Path, destination: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(file).map_err(archive_error)?;
    let staging = tempfile::tempdir()?;
    let mut selected = None;

    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(archive_error)?;
        let path = PathBuf::from(entry.name().map_err(archive_error)?.as_ref());
        validate_archive_path(&path)?;

        if entry.is_dir() {
            continue;
        }
        let regular = entry.is_file()
            && entry.unix_mode().is_none_or(|mode| {
                let file_type = mode & UNIX_FILE_TYPE_MASK;
                file_type == 0 || file_type == UNIX_REGULAR_FILE
            });
        if !regular || normalized(&path) != member {
            continue;
        }

        let output = copy_to_staging(&mut entry, staging.path(), &path)?;
        selected = Some(output);
    }

    write_selected(selected, member, destination)
}

fn extract_tar_gz<R: Read>(reader: R, member: &Path, destination: &Path) -> Result<()> {
    let decoder = GzDecoder::new(reader);
    let mut archive = tar::Archive::new(decoder);
    let staging = tempfile::tempdir()?;
    let mut selected = None;

    for entry in archive.entries().map_err(archive_error)? {
        let mut entry = entry.map_err(archive_error)?;
        let path = entry.path().map_err(archive_error)?.into_owned();
        validate_archive_path(&path)?;

        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            continue;
        }
        if !entry_type.is_file() || normalized(&path) != member {
            continue;
        }

        let output = copy_to_staging(&mut entry, staging.path(), &path)?;
        selected = Some(output);
    }

    write_selected(selected, member, destination)
}

fn validate_archive_path(path: &Path) -> Result<()> {
    let mut has_normal_component = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal_component = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Error::Archive("unsafe archive path".to_owned()));
            }
        }
    }
    if !has_normal_component || path.as_os_str().as_bytes().contains(&0) {
        return Err(Error::Archive("unsafe archive path".to_owned()));
    }
    Ok(())
}

fn copy_to_staging<R: Read>(reader: &mut R, staging: &Path, path: &Path) -> Result<PathBuf> {
    let output = staging.join(path);
    let parent = output
        .parent()
        .ok_or_else(|| Error::Archive("archive entry has no parent".to_owned()))?;
    std::fs::create_dir_all(parent)?;
    let mut file = File::create(&output)?;
    std::io::copy(reader, &mut file)?;
    file.flush()?;
    Ok(output)
}

/// Drops `.` components, so that `./bin/tool` and `bin/tool` name the same entry.
fn normalized(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, Component::CurDir))
        .collect()
}

fn write_selected(selected: Option<PathBuf>, member: &Path, destination: &Path) -> Result<()> {
    let selected = selected.ok_or_else(|| {
        Error::Archive(format!("file not found in archive: {}", member.display()))
    })?;
    let parent = destination.parent().ok_or_else(|| {
        Error::Archive(format!(
            "extraction destination has no parent: {}",
            destination.display()
        ))
    })?;
    std::fs::create_dir_all(parent)?;
    fsutil::copy_atomic(&selected, destination, BINARY_MODE)
}

fn decode_payload(payload: Vec<u8>) -> Result<Vec<u8>> {
    if !payload.starts_with(&[0x1f, 0x8b]) {
        return Ok(payload);
    }

    let decoder = GzDecoder::new(payload.as_slice());
    let mut decoded = Vec::new();
    decoder
        .take(xara::DEFAULT_MAX_FILE_SIZE + 1)
        .read_to_end(&mut decoded)
        .map_err(archive_error)?;
    if u64::try_from(decoded.len())
        .map_err(|_| Error::Archive("decoded payload size overflow".to_owned()))?
        > xara::DEFAULT_MAX_FILE_SIZE
    {
        return Err(Error::Archive(
            "decoded XAR Payload is too large".to_owned(),
        ));
    }
    Ok(decoded)
}

fn find_cpio_file(archive: &[u8], file_name: &str) -> Result<Range<usize>> {
    let mut offset = 0_usize;

    loop {
        if offset == archive.len() {
            return Err(missing_cpio_file(file_name));
        }
        let offset_u64 =
            u64::try_from(offset).map_err(|_| Error::Archive("offset overflow".to_owned()))?;
        let header_range = checked_range(archive.len(), offset_u64, ODC_HEADER_SIZE)?;
        let header = &archive[header_range.clone()];
        if &header[..6] != ODC_MAGIC {
            return Err(Error::Archive("unsupported CPIO format".to_owned()));
        }

        let mode = u32::try_from(parse_octal(&header[18..24])?)
            .map_err(|_| Error::Archive("CPIO mode overflow".to_owned()))?;
        let namesize = parse_octal(&header[59..65])?;
        let filesize = parse_octal(&header[65..76])?;
        if namesize == 0 {
            return Err(Error::Archive("invalid zero CPIO namesize".to_owned()));
        }

        let name_offset = u64::try_from(header_range.end)
            .map_err(|_| Error::Archive("offset overflow".to_owned()))?;
        let name_range = checked_range(archive.len(), name_offset, namesize)?;
        let data_offset = u64::try_from(name_range.end)
            .map_err(|_| Error::Archive("offset overflow".to_owned()))?;
        let data_range = checked_range(archive.len(), data_offset, filesize)?;
        let next_offset = checked_next_offset(offset, &data_range)?;

        let name = trim_trailing_nuls(&archive[name_range]);
        if name == ODC_TRAILER {
            return Err(missing_cpio_file(file_name));
        }
        if mode & UNIX_FILE_TYPE_MASK == UNIX_REGULAR_FILE && cpio_basename_matches(name, file_name)
        {
            return Ok(data_range);
        }
        offset = next_offset;
    }
}

fn checked_next_offset(offset: usize, data_range: &Range<usize>) -> Result<usize> {
    if data_range.end <= offset {
        return Err(Error::Archive("CPIO entry does not advance".to_owned()));
    }
    Ok(data_range.end)
}

fn checked_range(len: usize, offset: u64, size: u64) -> Result<Range<usize>> {
    let offset =
        usize::try_from(offset).map_err(|_| Error::Archive("offset overflow".to_owned()))?;
    let size = usize::try_from(size).map_err(|_| Error::Archive("size overflow".to_owned()))?;
    let end = offset
        .checked_add(size)
        .ok_or_else(|| Error::Archive("range overflow".to_owned()))?;
    if end > len {
        return Err(Error::Archive("truncated entry".to_owned()));
    }
    Ok(offset..end)
}

fn parse_octal(raw: &[u8]) -> Result<u64> {
    let text =
        std::str::from_utf8(raw).map_err(|_| Error::Archive("invalid octal field".to_owned()))?;
    let text =
        text.trim_matches(|character: char| character.is_ascii_whitespace() || character == '\0');
    u64::from_str_radix(text, 8).map_err(|_| Error::Archive("invalid octal field".to_owned()))
}

fn trim_trailing_nuls(mut name: &[u8]) -> &[u8] {
    while name.last() == Some(&0) {
        name = &name[..name.len() - 1];
    }
    name
}

fn cpio_basename_matches(name: &[u8], file_name: &str) -> bool {
    Path::new(OsStr::from_bytes(name))
        .file_name()
        .is_some_and(|basename| basename.as_bytes() == file_name.as_bytes())
}

fn missing_cpio_file(file_name: &str) -> Error {
    Error::Archive(format!("file not found in macOS package: {file_name}"))
}

fn archive_error(error: impl std::fmt::Display) -> Error {
    Error::Archive(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::checked_next_offset;
    use crate::Error;

    #[test]
    fn non_advancing_zero_length_entry_is_rejected() {
        let offset = 76;
        let zero_length_entry = offset..offset;

        let error = checked_next_offset(offset, &zero_length_entry).unwrap_err();

        assert!(matches!(
            error,
            Error::Archive(message) if message == "CPIO entry does not advance"
        ));
    }
}
