//! Opt-in compression: members written with the pinned deflate encoder.
//!
//! `tests/fixtures/zip/deflate-mixed.zip` pins the bytes of the pinned
//! encoder (it was produced by this writer and checked with a standard
//! reader). If it changes, the encoder changed: every compressed Archive
//! would be re-uploaded, so bump the encoder deliberately and refresh the
//! fixture in the same commit.

use std::io::{self, Read};

use sftpuploader_core::hash::sha256_hex;
use sftpuploader_core::zip::{DEFLATE_ENCODER, ZipEntry, ZipWriter, write_archive};

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/zip/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

fn expected(name: &str) -> (String, u64) {
    let sums = String::from_utf8(fixture("expected.sha256")).unwrap();
    sums.lines()
        .filter(|l| !l.starts_with('#'))
        .find_map(|line| {
            let mut parts = line.split(' ');
            let (hash, size, file) = (parts.next()?, parts.next()?, parts.next()?);
            (file == name).then(|| (hash.to_owned(), size.parse().unwrap()))
        })
        .unwrap_or_else(|| panic!("{name} is not in expected.sha256"))
}

fn stored(name: &str, content: &[u8]) -> ZipEntry<io::Cursor<Vec<u8>>> {
    ZipEntry::new(
        name,
        content.len() as u64,
        io::Cursor::new(content.to_vec()),
    )
}

fn deflated(name: &str, content: &[u8]) -> ZipEntry<io::Cursor<Vec<u8>>> {
    stored(name, content).deflated()
}

fn build(entries: Vec<ZipEntry<io::Cursor<Vec<u8>>>>) -> Vec<u8> {
    let mut out = Vec::new();
    let size = write_archive(&mut out, entries).unwrap();
    assert_eq!(size, out.len() as u64);
    out
}

/// A compressible text of about 9 KiB.
fn text() -> Vec<u8> {
    (0..300)
        .flat_map(|i| format!("line {i:04}: the quick brown fox jumps\n").into_bytes())
        .collect()
}

struct Read1 {
    name: String,
    method: zip::CompressionMethod,
    size: u64,
    compressed: u64,
    content: Vec<u8>,
}

fn read_all(bytes: &[u8]) -> Vec<Read1> {
    let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).expect("a valid zip");
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            let mut content = Vec::new();
            file.read_to_end(&mut content).expect("CRC and data check");
            Read1 {
                name: file.name().unwrap().into_owned(),
                method: file.compression(),
                size: file.size(),
                compressed: file.compressed_size(),
                content,
            }
        })
        .collect()
}

#[test]
fn a_deflated_member_is_read_back_by_a_standard_reader() {
    let text = text();
    let bytes = build(vec![deflated("logs/run.txt", &text)]);
    let entries = read_all(&bytes);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "logs/run.txt");
    assert_eq!(entries[0].method, zip::CompressionMethod::Deflated);
    assert_eq!(entries[0].size, text.len() as u64);
    assert!(entries[0].compressed < entries[0].size / 4, "it compresses");
    assert_eq!(entries[0].content, text);
}

#[test]
fn stored_and_deflated_members_mix_in_one_archive() {
    let text = text();
    let bytes = build(vec![
        stored("a/photo.jpg", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        deflated("a/notes.txt", &text),
        deflated("a/empty.txt", b""),
    ]);
    let entries = read_all(&bytes);
    let summary: Vec<(&str, zip::CompressionMethod)> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.method))
        .collect();
    assert_eq!(
        summary,
        [
            ("a/empty.txt", zip::CompressionMethod::Deflated),
            ("a/notes.txt", zip::CompressionMethod::Deflated),
            ("a/photo.jpg", zip::CompressionMethod::Stored),
        ]
    );
    assert_eq!(entries[0].content, b"");
    assert_eq!(entries[1].content, text);
    assert_eq!(entries[2].content, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
}

#[test]
fn the_pinned_encoder_gives_the_golden_bytes() {
    let bytes = build(vec![
        stored("a/photo.jpg", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        deflated("a/notes.txt", &text()),
        deflated("a/empty.txt", b""),
    ]);
    let (hash, size) = expected("deflate-mixed.zip");
    assert_eq!(bytes.len() as u64, size);
    assert_eq!(sha256_hex(&bytes), hash);
    assert!(bytes == fixture("deflate-mixed.zip"));
}

#[test]
fn the_same_members_always_give_the_same_compressed_bytes() {
    let one = build(vec![deflated("x.txt", &text())]);
    let two = build(vec![deflated("x.txt", &text())]);
    assert_eq!(one, two);
}

#[test]
fn the_incremental_writer_reports_both_sizes_of_a_deflated_entry() {
    use std::io::Write;
    let text = text();
    let mut zip = ZipWriter::new(Vec::new());
    zip.start_deflated_entry("t.txt", text.len() as u64)
        .unwrap();
    for chunk in text.chunks(1000) {
        zip.write_all(chunk).unwrap();
    }
    let info = zip.finish_entry().unwrap();
    assert_eq!(info.size, text.len() as u64);
    assert!(info.compressed_size < info.size);
    let (bytes, _) = zip.finish().unwrap();
    assert_eq!(read_all(&bytes)[0].content, text);
}

#[test]
fn a_deflated_member_declared_at_5_gib_gets_zip64_sizes() {
    // Declared size decides Zip64 before any data is read, as for stored
    // members; the reader takes the real sizes from the central extra.
    let bytes = build(vec![
        ZipEntry::new("huge.txt", 5 << 30, io::Cursor::new(text())).deflated(),
    ]);
    let entries = read_all(&bytes);
    assert_eq!(entries[0].method, zip::CompressionMethod::Deflated);
    assert_eq!(entries[0].content, text());
}

#[test]
fn the_encoder_is_pinned_to_the_locked_crate_version() {
    assert_eq!(DEFLATE_ENCODER.name, "miniz_oxide");
    assert_eq!(DEFLATE_ENCODER.level, 6);
    let lock =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock")).unwrap();
    // Other crates (the Tauri app's image stack) may lock another
    // miniz_oxide too; the encoder's pinned version must be one of them.
    let locked: Vec<String> = lock
        .split("[[package]]")
        .filter(|p| p.contains("name = \"miniz_oxide\""))
        .filter_map(|p| p.lines().find_map(|l| l.strip_prefix("version = ")))
        .map(|v| v.trim_matches('"').to_owned())
        .collect();
    assert!(
        locked.contains(&DEFLATE_ENCODER.version.to_owned()),
        "encoder {} not in Cargo.lock {locked:?}",
        DEFLATE_ENCODER.version
    );
}
