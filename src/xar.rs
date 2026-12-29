//! Reads one file from a XAR archive, the container of macOS packages.
//!
//! The table of contents is read leniently, because published packages repeat the `<name>` of
//! each file, which strict parsers reject. Only the fields needed to locate a file are used.

use std::io::{Read, Seek, SeekFrom};

use flate2::read::{GzDecoder, ZlibDecoder};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};

use crate::archive::archive_error;
use crate::{Error, Result};

pub const MAX_FILE_SIZE: u64 = 4 << 30;
const MAX_TOC_SIZE: u64 = 16 << 20;
const MAGIC: &[u8; 4] = b"xar!";
const HEADER_SIZE: usize = 28;
const RAW_ENCODING: &str = "application/octet-stream";

#[derive(Debug, Default)]
struct Entry {
    name: String,
    file_type: String,
    offset: String,
    length: String,
    size: String,
    encoding: Option<String>,
}

impl Entry {
    /// Returns the field that the text of the element at `path` belongs to.
    ///
    /// Matching the parent keeps out the `<name>`, `<offset>` and similar elements of extended
    /// attributes, which describe other data.
    fn field(&mut self, path: &[String]) -> Option<&mut String> {
        let mut names = path.iter().rev().map(String::as_str);
        match (names.next()?, names.next()?, names.next()?) {
            ("name", "file", _) => Some(&mut self.name),
            ("type", "file", _) => Some(&mut self.file_type),
            ("offset", "data", "file") => Some(&mut self.offset),
            ("length", "data", "file") => Some(&mut self.length),
            ("size", "data", "file") => Some(&mut self.size),
            _ => None,
        }
    }
}

/// Reads and decodes the first regular file called `name`.
pub fn read_file(mut archive: impl Read + Seek, name: &str) -> Result<Vec<u8>> {
    let (toc, heap) = read_toc(&mut archive)?;
    let entry =
        find_entry(&toc, name)?.ok_or_else(|| Error::Archive(format!("missing XAR {name}")))?;
    if entry.file_type.trim() != "file" {
        return Err(Error::Archive(format!("XAR {name} is not a regular file")));
    }

    let offset = parse_number("offset", &entry.offset)?;
    let length = parse_number("length", &entry.length)?;
    let size = parse_number("size", &entry.size)?;
    if size > MAX_FILE_SIZE {
        return Err(Error::Archive(format!(
            "entry declares {size} uncompressed bytes, over the limit of {MAX_FILE_SIZE}"
        )));
    }

    let start = heap
        .checked_add(offset)
        .ok_or_else(|| Error::Archive("XAR offset overflow".to_owned()))?;
    archive.seek(SeekFrom::Start(start))?;
    decode(
        archive.take(length),
        entry.encoding.as_deref().unwrap_or(RAW_ENCODING),
        size,
    )
}

/// Returns the XML table of contents and the offset of the heap that follows it.
fn read_toc(archive: &mut impl Read) -> Result<(String, u64)> {
    let mut header = [0_u8; HEADER_SIZE];
    archive.read_exact(&mut header).map_err(archive_error)?;
    if !header.starts_with(MAGIC) {
        return Err(Error::Archive("invalid XAR magic".to_owned()));
    }
    let header_size = u64::from(u16::from_be_bytes([header[4], header[5]]));
    let extra = header_size
        .checked_sub(HEADER_SIZE as u64)
        .ok_or_else(|| Error::Archive("invalid XAR header size".to_owned()))?;
    let mut toc_length = [0_u8; 8];
    toc_length.copy_from_slice(&header[8..16]);
    let toc_length = u64::from_be_bytes(toc_length);
    let heap = header_size
        .checked_add(toc_length)
        .ok_or_else(|| Error::Archive("XAR table of contents overflow".to_owned()))?;

    std::io::copy(&mut archive.by_ref().take(extra), &mut std::io::sink())?;
    let mut toc = String::new();
    ZlibDecoder::new(archive.take(toc_length))
        .take(MAX_TOC_SIZE + 1)
        .read_to_string(&mut toc)
        .map_err(archive_error)?;
    if toc.len() as u64 > MAX_TOC_SIZE {
        return Err(Error::Archive(
            "XAR table of contents is too large".to_owned(),
        ));
    }
    Ok((toc, heap))
}

fn find_entry(toc: &str, name: &str) -> Result<Option<Entry>> {
    let mut reader = Reader::from_str(toc);
    let mut path = Vec::new();
    // Files nest inside directories, so the innermost open file owns the current element.
    let mut files: Vec<Entry> = Vec::new();

    loop {
        match reader.read_event().map_err(archive_error)? {
            Event::Start(element) => {
                path.push(element.name().as_ref().to_owned());
                if path.last().is_some_and(|element| element == "file") {
                    files.push(Entry::default());
                }
                if let Some(file) = files.last_mut() {
                    if let Some(field) = file.field(&path) {
                        // The last of repeated elements wins.
                        field.clear();
                    }
                    read_encoding(file, &path, &element)?;
                }
            }
            Event::Empty(element) => {
                if let Some(file) = files.last_mut() {
                    path.push(element.name().as_ref().to_owned());
                    read_encoding(file, &path, &element)?;
                    path.pop();
                }
            }
            Event::Text(text) => {
                if let Some(field) = files.last_mut().and_then(|file| file.field(&path)) {
                    field.push_str(&text.xml10_content());
                }
            }
            Event::End(_) => {
                if path.pop().is_some_and(|element| element == "file")
                    && let Some(file) = files.pop()
                    && file.name == name
                {
                    return Ok(Some(file));
                }
            }
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

fn read_encoding(file: &mut Entry, path: &[String], element: &BytesStart<'_>) -> Result<()> {
    if !path.ends_with(&["file", "data", "encoding"].map(str::to_owned)) {
        return Ok(());
    }
    for attribute in element.attributes() {
        let attribute = attribute.map_err(archive_error)?;
        if attribute.key.as_ref() == "style" {
            let style = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(archive_error)?;
            file.encoding = Some(style.into_owned());
        }
    }
    Ok(())
}

fn parse_number(field: &str, value: &str) -> Result<u64> {
    value
        .trim()
        .parse()
        .map_err(|error| Error::Archive(format!("invalid XAR {field} {value:?}: {error}")))
}

fn decode(mut stored: impl Read, encoding: &str, size: u64) -> Result<Vec<u8>> {
    let mut content = Vec::new();
    // One byte more than declared is enough to detect a wrong size.
    let limit = size + 1;
    match encoding {
        RAW_ENCODING => stored.take(limit).read_to_end(&mut content),
        "application/x-gzip" => {
            // Despite the name, `xar` stores a zlib stream. Accept a real gzip stream too.
            let mut magic = Vec::new();
            stored.by_ref().take(2).read_to_end(&mut magic)?;
            let is_gzip = magic == [0x1f, 0x8b];
            let stored = std::io::Cursor::new(magic).chain(stored);
            if is_gzip {
                GzDecoder::new(stored).take(limit).read_to_end(&mut content)
            } else {
                ZlibDecoder::new(stored)
                    .take(limit)
                    .read_to_end(&mut content)
            }
        }
        other => {
            return Err(Error::Archive(format!("unsupported XAR encoding {other}")));
        }
    }
    .map_err(archive_error)?;

    if content.len() as u64 != size {
        return Err(Error::Archive(format!(
            "XAR entry does not have its declared size of {size} bytes"
        )));
    }
    Ok(content)
}
