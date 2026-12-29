//! Builders for ZIP, TAR.GZ, and macOS package fixtures.

use std::io::Write;

use flate2::Compression;
use flate2::write::{GzEncoder, ZlibEncoder};

pub const REGULAR_FILE: u32 = 0o100644;
pub const DIRECTORY: u32 = 0o040755;

#[derive(Clone, Copy)]
pub struct OdcEntry<'a> {
    pub name: &'a str,
    pub content: &'a [u8],
    pub mode: u32,
}

pub fn octal(value: u64, width: usize) -> String {
    format!("{value:0width$o}", width = width)
}

pub fn gzip_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

pub fn zlib_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

pub fn zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, content) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(content).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

pub fn zip_symlink(name: &str, target: &[u8]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default().external_attributes(0o120777 << 16);
    writer.start_file(name, options).unwrap();
    writer.write_all(target).unwrap();
    writer.finish().unwrap().into_inner()
}

pub fn tar_gz_archive(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, content, entry_type) in entries {
        append_tar_entry(&mut builder, name, content, *entry_type);
    }
    builder.into_inner().unwrap().finish().unwrap()
}

pub fn append_tar_entry<W: Write>(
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

pub fn write_odc_entry_raw(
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

pub fn write_odc_entry(buffer: &mut Vec<u8>, name: &str, content: &[u8], mode: u32) {
    let mut name_with_nul = name.as_bytes().to_vec();
    name_with_nul.push(0);
    write_odc_entry_raw(buffer, &name_with_nul, content, mode, None, None);
}

pub fn odc_cpio(entries: &[OdcEntry<'_>]) -> Vec<u8> {
    let mut buffer = Vec::new();
    for entry in entries {
        write_odc_entry(&mut buffer, entry.name, entry.content, entry.mode);
    }
    write_odc_entry(&mut buffer, "TRAILER!!!", b"", 0);
    buffer
}

pub fn xar_package(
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
    xar_with_toc(&toc, stored_payload)
}

pub fn xar_with_toc(toc: &str, heap: &[u8]) -> Vec<u8> {
    let compressed_toc = zlib_bytes(toc.as_bytes());
    let mut package = Vec::new();
    package.extend_from_slice(b"xar!");
    package.extend_from_slice(&28u16.to_be_bytes());
    package.extend_from_slice(&1u16.to_be_bytes());
    package.extend_from_slice(&(compressed_toc.len() as u64).to_be_bytes());
    package.extend_from_slice(&(toc.len() as u64).to_be_bytes());
    package.extend_from_slice(&0u32.to_be_bytes());
    package.extend_from_slice(&compressed_toc);
    package.extend_from_slice(heap);
    package
}

pub fn go_style_package(cpio: &[u8]) -> Vec<u8> {
    let payload = gzip_bytes(cpio);
    xar_package(
        &payload,
        0,
        payload.len() as u64,
        payload.len() as u64,
        "application/octet-stream",
    )
}
