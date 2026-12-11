//! The deterministic zip writer, seen from outside: the bytes it produces.
//!
//! The fixtures in `tests/fixtures/zip` are synthetic. `golden-468.zip` is
//! the stored-only golden Archive the earlier .NET tool produces for three
//! synthetic members (its SHA-256 is pinned below); the other fixtures were
//! derived by hand from the same byte layout. Tests only compare against
//! them, they never regenerate them.

use std::io::{self, Read, Write};

use sftpuploader_core::hash::sha256_hex;
use sftpuploader_core::zip::{ZipEntry, ZipWriter, write_archive};

const GOLDEN_SHA256: &str = "a441b9f5882826aae1b153bf2d7169496eafd624342ae7fc17a5c158c7ba9b22";
const GIB: u64 = 1 << 30;

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/zip/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"))
}

/// `(sha256, size)` of a fixture, from `expected.sha256`.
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

/// A member whose declared size is its real size.
fn member(name: &str, content: &[u8]) -> ZipEntry<io::Cursor<Vec<u8>>> {
    ZipEntry::new(
        name,
        content.len() as u64,
        io::Cursor::new(content.to_vec()),
    )
}

fn build<R: Read>(entries: Vec<ZipEntry<R>>) -> Vec<u8> {
    let mut out = Vec::new();
    let size = write_archive(&mut out, entries).expect("writing to memory cannot fail");
    assert_eq!(
        size,
        out.len() as u64,
        "the reported size is the bytes written"
    );
    out
}

fn assert_matches_fixture(bytes: &[u8], name: &str) {
    let (hash, size) = expected(name);
    assert_eq!(bytes.len() as u64, size, "{name}: size");
    assert_eq!(sha256_hex(bytes), hash, "{name}: SHA-256");
    if name.ends_with(".zip") {
        assert!(bytes == fixture(name).as_slice(), "{name}: bytes differ");
    }
}

#[test]
fn the_golden_archive_is_reproduced_byte_for_byte() {
    let bytes = build(vec![
        member(
            "slide/tile-0001.jpg",
            b"The quick brown fox jumps over the lazy dog\n",
        ),
        member("slide/ångström.jpg", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
        member("slide/sub/empty.jpg", b""),
    ]);
    assert_eq!(bytes.len(), 468);
    assert_eq!(sha256_hex(&bytes), GOLDEN_SHA256);
    assert_eq!(fixture("golden-468.zip"), bytes);
}

/// A member whose declared size differs from its content, to reach the
/// Zip64 paths without gigabytes of data. Such an Archive is only for byte
/// comparison: its sizes are deliberately inconsistent.
fn declared(name: &str, declared_size: u64, content: &[u8]) -> ZipEntry<io::Cursor<Vec<u8>>> {
    ZipEntry::new(name, declared_size, io::Cursor::new(content.to_vec()))
}

/// Opens an Archive with a standard reader and returns `(name, content)` of
/// every entry, checking the stored method and the fixed timestamp.
fn read_with_standard_reader(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).expect("a valid zip");
    (0..archive.len())
        .map(|i| {
            let mut file = archive.by_index(i).unwrap();
            assert_eq!(file.compression(), zip::CompressionMethod::Stored);
            assert_eq!(file.size(), file.compressed_size());
            let modified = file.last_modified().expect("a DOS timestamp");
            assert_eq!(
                (modified.year(), modified.month(), modified.day()),
                (1980, 1, 1)
            );
            assert_eq!(
                (modified.hour(), modified.minute(), modified.second()),
                (0, 0, 0)
            );
            assert_eq!(file.unix_mode(), Some(0o100644));
            let mut content = Vec::new();
            file.read_to_end(&mut content).unwrap();
            (file.name().unwrap().into_owned(), content)
        })
        .collect()
}

#[test]
fn a_standard_reader_reads_the_golden_archive_in_utf16_order() {
    let entries = read_with_standard_reader(&fixture("golden-468.zip"));
    let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "slide/sub/empty.jpg",
            "slide/tile-0001.jpg",
            "slide/ångström.jpg"
        ]
    );
    assert_eq!(entries[2].1, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
}

#[test]
fn a_member_declared_at_5_gib_gets_zip64_headers() {
    let bytes = build(vec![
        declared("small.txt", 5, b"hello"),
        declared("huge.bin", 5 * GIB, b"world"),
    ]);
    assert_matches_fixture(&bytes, "zip64-declared.zip");
}

#[test]
fn zip64_starts_exactly_at_a_declared_size_of_0xffffffff() {
    let below = build(vec![declared("edge.bin", 0xFFFF_FFFE, b"edge")]);
    assert_matches_fixture(&below, "size-below-zip64.zip");
    let at = build(vec![declared("edge.bin", 0xFFFF_FFFF, b"edge")]);
    assert_matches_fixture(&at, "size-at-zip64.zip");
}

const ORDERING_NAMES: [&str; 11] = [
    "b.txt",
    "B.txt",
    "a.txt",
    "é.txt",
    "\u{FF21}.txt",
    "\u{1F600}.txt",
    "\u{E000}.txt",
    "z/a.txt",
    "z.txt",
    "a-b.txt",
    "a_b.txt",
];

#[test]
fn entries_are_sorted_by_utf16_code_units_whatever_the_input_order() {
    let entries = ORDERING_NAMES
        .iter()
        .map(|name| member(name, name.as_bytes()))
        .collect();
    let bytes = build(entries);
    assert_matches_fixture(&bytes, "ordering.zip");

    let names: Vec<String> = read_with_standard_reader(&bytes)
        .into_iter()
        .map(|(name, content)| {
            assert_eq!(name.as_bytes(), content, "names are stored as UTF-8");
            name
        })
        .collect();
    // A surrogate pair (U+1F600) sorts before U+E000..U+FFFF in UTF-16,
    // unlike in UTF-8 or code point order.
    assert_eq!(
        names,
        [
            "B.txt",
            "a-b.txt",
            "a.txt",
            "a_b.txt",
            "b.txt",
            "z.txt",
            "z/a.txt",
            "é.txt",
            "\u{1F600}.txt",
            "\u{E000}.txt",
            "\u{FF21}.txt",
        ]
    );
}

#[test]
fn an_empty_member_has_no_data_and_a_zero_crc() {
    let bytes = build(vec![member("empty.txt", b"")]);
    assert_matches_fixture(&bytes, "empty-file.zip");
    assert_eq!(
        read_with_standard_reader(&bytes),
        [("empty.txt".to_owned(), vec![])]
    );
}

#[test]
fn an_empty_archive_is_only_the_end_record() {
    let bytes = build(Vec::<ZipEntry<io::Empty>>::new());
    assert_matches_fixture(&bytes, "empty-archive.zip");
    let mut eocd = vec![0x50, 0x4B, 0x05, 0x06];
    eocd.resize(22, 0);
    assert_eq!(bytes, eocd);
}

fn empty_entries(count: usize) -> Vec<u8> {
    build(
        (0..count)
            .map(|i| ZipEntry::new(format!("f{i:05}"), 0, io::empty()))
            .collect(),
    )
}

#[test]
fn the_zip64_end_records_start_at_65535_entries() {
    let below = empty_entries(65_534);
    assert_matches_fixture(&below, "empty-entries-65534");
    assert_eq!(&below[below.len() - 22..below.len() - 18], b"PK\x05\x06");
    assert_eq!(
        below[below.len() - 14..below.len() - 12],
        65_534u16.to_le_bytes()
    );

    let at = empty_entries(65_535);
    assert_matches_fixture(&at, "empty-entries-65535");
    // Zip64 end record (56) and locator (20) sit before the 22-byte EOCD,
    // whose counts and directory fields are all saturated.
    assert_eq!(&at[at.len() - 98..at.len() - 94], b"PK\x06\x06");
    assert_eq!(&at[at.len() - 42..at.len() - 38], b"PK\x06\x07");
    assert_eq!(
        at[at.len() - 14..at.len() - 2],
        [0xFF; 12],
        "entry counts, directory size and offset are 0xFFFF / 0xFFFFFFFF"
    );
}

#[test]
fn seventy_thousand_entries_are_readable_and_end_with_f69999() {
    let bytes = empty_entries(70_000);
    assert_matches_fixture(&bytes, "empty-entries-70000");
    let archive = zip::ZipArchive::new(io::Cursor::new(&bytes)).expect("a valid zip");
    assert_eq!(archive.len(), 70_000);
    assert_eq!(archive.name_for_index(69_999).unwrap().unwrap(), "f69999");
}

#[test]
fn the_writer_refuses_entries_out_of_order_or_repeated() {
    let mut zip = ZipWriter::new(Vec::new());
    zip.start_entry("b", 0).unwrap();
    zip.finish_entry().unwrap();
    let err = zip.start_entry("a", 0).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    let err = zip.start_entry("b", 0).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
}

/// A sink that keeps every byte except those inside one data region, which
/// it only counts (so more than 4 GiB can stream through in a test).
struct SkipRegion {
    position: u64,
    skip: std::ops::Range<u64>,
    kept: Vec<u8>,
}

impl Write for SkipRegion {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let start = self.position;
        let end = start + buf.len() as u64;
        let before_end = end.min(self.skip.start).max(start);
        self.kept
            .extend_from_slice(&buf[..(before_end - start) as usize]);
        let after_start = start.max(self.skip.end).min(end);
        self.kept
            .extend_from_slice(&buf[(after_start - start) as usize..]);
        self.position = end;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn le16(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}
fn le32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}
fn le64(v: u64) -> [u8; 8] {
    v.to_le_bytes()
}

/// Over 4 GiB of zeros really streamed: a real Zip64 member, then a small
/// member whose local header lies beyond 4 GiB (non-Zip64 locally, an
/// offset-only Zip64 extra in the central directory), then the Zip64 end
/// records because the directory starts beyond 4 GiB. The expected bytes
/// are derived by hand from the layout; the CRC-32 values were computed
/// independently.
#[test]
fn members_beyond_4_gib_get_real_zip64_sizes_and_offsets() {
    const BIG: u64 = 0x1_0000_0010;
    const BIG_CRC: u32 = 0xC9EF_F1BD;
    const TAIL_CRC: u32 = 0x7C37_B45D;
    let data_start = 30 + 7 + 20;
    let mut sink = SkipRegion {
        position: 0,
        skip: data_start..data_start + BIG,
        kept: Vec::new(),
    };
    let size = write_archive(
        &mut sink,
        vec![
            ZipEntry::new(
                "tail.txt",
                4,
                Box::new(io::Cursor::new(b"tail".to_vec())) as Box<dyn Read>,
            ),
            ZipEntry::new("big.bin", BIG, Box::new(io::repeat(0).take(BIG))),
        ],
    )
    .unwrap();

    let tail_offset = data_start + BIG + 24;
    let central_offset = tail_offset + 30 + 8 + 4 + 16;
    let mut want = Vec::new();
    // big.bin: Zip64 local header with zeroed sizes in its extra.
    want.extend(le32(0x0403_4B50));
    want.extend(le16(45));
    want.extend(le16(0x0808));
    want.extend([0, 0, 0, 0]);
    want.extend(le16(0x0021));
    want.extend(le32(0));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(le16(7));
    want.extend(le16(20));
    want.extend(b"big.bin");
    want.extend(le16(1));
    want.extend(le16(16));
    want.extend([0; 16]);
    // (data skipped) then a 24-byte descriptor.
    want.extend(le32(0x0807_4B50));
    want.extend(le32(BIG_CRC));
    want.extend(le64(BIG));
    want.extend(le64(BIG));
    // tail.txt: an ordinary local header, although it starts beyond 4 GiB.
    want.extend(le32(0x0403_4B50));
    want.extend(le16(20));
    want.extend(le16(0x0808));
    want.extend([0, 0, 0, 0]);
    want.extend(le16(0x0021));
    want.extend(le32(0));
    want.extend(le32(0));
    want.extend(le32(0));
    want.extend(le16(8));
    want.extend(le16(0));
    want.extend(b"tail.txt");
    want.extend(b"tail");
    want.extend(le32(0x0807_4B50));
    want.extend(le32(TAIL_CRC));
    want.extend(le32(4));
    want.extend(le32(4));
    // Central record of big.bin: both sizes in the extra.
    want.extend(le32(0x0201_4B50));
    want.extend(le16(0x032D));
    want.extend(le16(45));
    want.extend(le16(0x0808));
    want.extend([0, 0, 0, 0]);
    want.extend(le16(0x0021));
    want.extend(le32(BIG_CRC));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(le16(7));
    want.extend(le16(20));
    want.extend([0; 6]);
    want.extend(le32(0x81A4_0000));
    want.extend(le32(0));
    want.extend(b"big.bin");
    want.extend(le16(1));
    want.extend(le16(16));
    want.extend(le64(BIG));
    want.extend(le64(BIG));
    // Central record of tail.txt: only the offset in the extra.
    want.extend(le32(0x0201_4B50));
    want.extend(le16(0x032D));
    want.extend(le16(45));
    want.extend(le16(0x0808));
    want.extend([0, 0, 0, 0]);
    want.extend(le16(0x0021));
    want.extend(le32(TAIL_CRC));
    want.extend(le32(4));
    want.extend(le32(4));
    want.extend(le16(8));
    want.extend(le16(12));
    want.extend([0; 6]);
    want.extend(le32(0x81A4_0000));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(b"tail.txt");
    want.extend(le16(1));
    want.extend(le16(8));
    want.extend(le64(tail_offset));
    let central_size = (46 + 7 + 20) + (46 + 8 + 12);
    let zip64_eocd_offset = central_offset + central_size;
    // Zip64 end record and locator, then the saturated EOCD.
    want.extend(le32(0x0606_4B50));
    want.extend(le64(44));
    want.extend(le16(0x032D));
    want.extend(le16(45));
    want.extend(le32(0));
    want.extend(le32(0));
    want.extend(le64(2));
    want.extend(le64(2));
    want.extend(le64(central_size));
    want.extend(le64(central_offset));
    want.extend(le32(0x0706_4B50));
    want.extend(le32(0));
    want.extend(le64(zip64_eocd_offset));
    want.extend(le32(1));
    want.extend(le32(0x0605_4B50));
    want.extend([0; 4]);
    want.extend(le16(0xFFFF));
    want.extend(le16(0xFFFF));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(le32(0xFFFF_FFFF));
    want.extend(le16(0));

    assert_eq!(size, zip64_eocd_offset + 56 + 20 + 22);
    assert_eq!(sink.position, size);
    assert_eq!(sink.kept, want);
}
