//! The deterministic zip writer used for Archives (stored by default).
//!
//! The same members always give the same bytes, and those bytes match the
//! earlier .NET tool's stored-only Archives:
//!
//! - entries sorted by UTF-16 ordinal ([`crate::manifest::compare_paths`]),
//!   UTF-8 names (flag bit 11 always set), no directory entries, no comments;
//! - method 0 (stored), DOS time 00:00 on 1980-01-01, version made by Unix
//!   4.5, external attributes `0o100644 << 16`, no timestamps in extras;
//! - a data descriptor (with signature) after every entry; the local header
//!   carries CRC and sizes of 0;
//! - Zip64 per entry when the *declared* size is at least `0xFFFFFFFF`
//!   (decided before any data is read), an offset-only central extra for an
//!   entry that starts at or beyond `0xFFFFFFFF`, and the Zip64 end records
//!   when there are at least 65,535 entries or the central directory's
//!   offset or size reaches `0xFFFFFFFF`.
//!
//! Members may opt in to compression ([`ZipEntry::deflated`],
//! [`ZipWriter::start_deflated_entry`]): method 8, raw deflate from the
//! pinned [`DEFLATE_ENCODER`]. Everything else stays as above, so an Archive
//! with no compressed member keeps the stored-only bytes exactly.
//!
//! The writer never reads the clock or the file system and needs no `Seek`:
//! it counts the bytes it writes. Hash the output stream to get the Archive's
//! SHA-256. The writer records the bytes actually written per entry; checking
//! them against the declared size is the caller's job (an Archive builder
//! fails the Archive when a member changed while it was read).

use std::cmp::Ordering;
use std::io::{self, Read, Write};

use miniz_oxide::deflate::core::CompressorOxide;
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

use crate::manifest::compare_paths;

/// The deflate encoder compressed members are written with. Pinned exactly
/// (crate, version, level): the same input then always gives the same
/// bytes. Changing any of these changes every compressed Archive, which the
/// next Run then re-uploads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Encoder {
    pub name: &'static str,
    pub version: &'static str,
    pub level: u8,
}

/// The pinned deflate encoder (`packaging.encoder` in the Manifest).
pub const DEFLATE_ENCODER: Encoder = Encoder {
    name: "miniz_oxide",
    version: "0.9.1",
    level: 6,
};

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

const LOCAL_HEADER_SIG: u32 = 0x0403_4B50;
const DATA_DESCRIPTOR_SIG: u32 = 0x0807_4B50;
const CENTRAL_HEADER_SIG: u32 = 0x0201_4B50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4B50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4B50;
const EOCD_SIG: u32 = 0x0605_4B50;

const FLAGS: u16 = 0x0808; // bit 3: data descriptor, bit 11: UTF-8 names
const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = 0x0021; // 1980-01-01
const VERSION_MADE_BY: u16 = 0x032D; // Unix, spec 4.5
const VERSION_NEEDED: u16 = 20;
const VERSION_NEEDED_ZIP64: u16 = 45;
const EXTERNAL_ATTRIBUTES: u32 = 0x81A4_0000; // regular file, 0644
const ZIP64_EXTRA_ID: u16 = 0x0001;

const U32_LIMIT: u64 = 0xFFFF_FFFF;
const U16_LIMIT: u64 = 0xFFFF;

/// Orders entry names as the Archive stores them (UTF-16 ordinal).
pub fn compare_entry_names(a: &str, b: &str) -> Ordering {
    compare_paths(a, b)
}

/// One member to pack: its entry name, the size the Source listed for it
/// (which decides Zip64) and its content.
#[derive(Debug)]
pub struct ZipEntry<R> {
    pub name: String,
    pub declared_size: u64,
    pub content: R,
    /// Written with the pinned deflate encoder rather than stored.
    pub deflate: bool,
}

impl<R> ZipEntry<R> {
    pub fn new(name: impl Into<String>, declared_size: u64, content: R) -> Self {
        Self {
            name: name.into(),
            declared_size,
            content,
            deflate: false,
        }
    }

    /// The same member, compressed with the pinned deflate encoder.
    pub fn deflated(mut self) -> Self {
        self.deflate = true;
        self
    }
}

/// What the writer recorded for a finished entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryInfo {
    /// Content bytes actually written for the entry (uncompressed).
    pub size: u64,
    /// Bytes the entry's data takes in the Archive (equal to `size` when
    /// stored).
    pub compressed_size: u64,
    pub crc32: u32,
}

/// Writes a whole Archive from members given in any order (they are sorted
/// here) and returns its size in bytes.
pub fn write_archive<W: Write, R: Read>(out: W, mut entries: Vec<ZipEntry<R>>) -> io::Result<u64> {
    entries.sort_by(|a, b| compare_entry_names(&a.name, &b.name));
    let mut zip = ZipWriter::new(out);
    let mut buffer = vec![0u8; 256 * 1024];
    for mut entry in entries {
        if entry.deflate {
            zip.start_deflated_entry(&entry.name, entry.declared_size)?;
        } else {
            zip.start_entry(&entry.name, entry.declared_size)?;
        }
        loop {
            let read = match entry.content.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            zip.write_all(&buffer[..read])?;
        }
        zip.finish_entry()?;
    }
    let (_, size) = zip.finish()?;
    Ok(size)
}

struct CentralRecord {
    name: Vec<u8>,
    zip64: bool,
    method: u16,
    offset: u64,
    crc32: u32,
    size: u64,
    compressed_size: u64,
}

struct OpenEntry {
    record: CentralRecord,
    hasher: crc32fast::Hasher,
    deflater: Option<Box<CompressorOxide>>,
}

/// The incremental writer: [`start_entry`](Self::start_entry), write the
/// content through [`Write`], [`finish_entry`](Self::finish_entry), repeat,
/// then [`finish`](Self::finish). Entries must come in
/// [`compare_entry_names`] order with unique names; anything else is an
/// `InvalidInput` error, so an Archive's bytes never depend on input order.
pub struct ZipWriter<W: Write> {
    out: W,
    position: u64,
    central: Vec<CentralRecord>,
    open: Option<OpenEntry>,
    last_name: Option<String>,
}

impl<W: Write> ZipWriter<W> {
    pub fn new(out: W) -> Self {
        Self {
            out,
            position: 0,
            central: Vec::new(),
            open: None,
            last_name: None,
        }
    }

    /// Bytes written so far.
    pub fn position(&self) -> u64 {
        self.position
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.out.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }

    /// Writes the local header of the next entry, stored.
    pub fn start_entry(&mut self, name: &str, declared_size: u64) -> io::Result<()> {
        self.start(name, declared_size, false)
    }

    /// Writes the local header of the next entry, compressed with the
    /// pinned [`DEFLATE_ENCODER`].
    pub fn start_deflated_entry(&mut self, name: &str, declared_size: u64) -> io::Result<()> {
        self.start(name, declared_size, true)
    }

    fn start(&mut self, name: &str, declared_size: u64, deflate: bool) -> io::Result<()> {
        if self.open.is_some() {
            return Err(invalid("an entry is still open"));
        }
        if let Some(last) = &self.last_name
            && compare_entry_names(last, name) != Ordering::Less
        {
            return Err(invalid(&format!(
                "entry '{name}' is out of order or repeated after '{last}'"
            )));
        }
        let name_bytes = name.as_bytes().to_vec();
        let name_len = u16::try_from(name_bytes.len())
            .map_err(|_| invalid(&format!("entry name '{name}' is longer than 65535 bytes")))?;
        let zip64 = declared_size >= U32_LIMIT;
        let offset = self.position;
        let method = if deflate {
            METHOD_DEFLATE
        } else {
            METHOD_STORED
        };

        let mut header = Vec::with_capacity(30 + name_bytes.len() + 20);
        header.extend_from_slice(&LOCAL_HEADER_SIG.to_le_bytes());
        header.extend_from_slice(
            &if zip64 {
                VERSION_NEEDED_ZIP64
            } else {
                VERSION_NEEDED
            }
            .to_le_bytes(),
        );
        header.extend_from_slice(&FLAGS.to_le_bytes());
        header.extend_from_slice(&method.to_le_bytes());
        header.extend_from_slice(&DOS_TIME.to_le_bytes());
        header.extend_from_slice(&DOS_DATE.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes()); // CRC: in the descriptor
        let size_field: u32 = if zip64 { u32::MAX } else { 0 };
        header.extend_from_slice(&size_field.to_le_bytes());
        header.extend_from_slice(&size_field.to_le_bytes());
        header.extend_from_slice(&name_len.to_le_bytes());
        header.extend_from_slice(&(if zip64 { 20u16 } else { 0 }).to_le_bytes());
        header.extend_from_slice(&name_bytes);
        if zip64 {
            // Sizes are left zero here; the descriptor holds the real ones.
            header.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
            header.extend_from_slice(&16u16.to_le_bytes());
            header.extend_from_slice(&[0u8; 16]);
        }
        self.put(&header)?;

        self.last_name = Some(name.to_owned());
        self.open = Some(OpenEntry {
            record: CentralRecord {
                name: name_bytes,
                zip64,
                method,
                offset,
                crc32: 0,
                size: 0,
                compressed_size: 0,
            },
            hasher: crc32fast::Hasher::new(),
            deflater: deflate.then(|| {
                let mut deflater = Box::<CompressorOxide>::default();
                deflater.set_format_and_level(DataFormat::Raw, DEFLATE_ENCODER.level);
                deflater
            }),
        });
        Ok(())
    }

    /// Writes the data descriptor of the open entry.
    pub fn finish_entry(&mut self) -> io::Result<EntryInfo> {
        let OpenEntry {
            mut record,
            hasher,
            deflater,
        } = self
            .open
            .take()
            .ok_or_else(|| invalid("no entry is open"))?;
        if let Some(mut deflater) = deflater {
            record.compressed_size += self.deflate(&mut deflater, &[], MZFlush::Finish)?;
        } else {
            record.compressed_size = record.size;
        }
        record.crc32 = hasher.finalize();
        let mut descriptor = Vec::with_capacity(24);
        descriptor.extend_from_slice(&DATA_DESCRIPTOR_SIG.to_le_bytes());
        descriptor.extend_from_slice(&record.crc32.to_le_bytes());
        if record.zip64 {
            descriptor.extend_from_slice(&record.compressed_size.to_le_bytes());
            descriptor.extend_from_slice(&record.size.to_le_bytes());
        } else {
            let grew =
                || invalid("an entry declared below 4 GiB grew beyond it while being written");
            let compressed = u32::try_from(record.compressed_size).map_err(|_| grew())?;
            let size = u32::try_from(record.size).map_err(|_| grew())?;
            descriptor.extend_from_slice(&compressed.to_le_bytes());
            descriptor.extend_from_slice(&size.to_le_bytes());
        }
        self.put(&descriptor)?;
        let info = EntryInfo {
            size: record.size,
            compressed_size: record.compressed_size,
            crc32: record.crc32,
        };
        self.central.push(record);
        Ok(info)
    }

    /// Writes the central directory and end records; returns the output and
    /// the Archive's size in bytes.
    pub fn finish(mut self) -> io::Result<(W, u64)> {
        if self.open.is_some() {
            return Err(invalid("an entry is still open"));
        }
        let central_offset = self.position;
        let records = std::mem::take(&mut self.central);
        for record in &records {
            let mut extra = Vec::new();
            if record.zip64 {
                extra.extend_from_slice(&record.size.to_le_bytes());
                extra.extend_from_slice(&record.compressed_size.to_le_bytes());
            }
            let offset_in_extra = record.offset >= U32_LIMIT;
            if offset_in_extra {
                extra.extend_from_slice(&record.offset.to_le_bytes());
            }
            let has_extra = !extra.is_empty();

            let mut header = Vec::with_capacity(46 + record.name.len() + 28);
            header.extend_from_slice(&CENTRAL_HEADER_SIG.to_le_bytes());
            header.extend_from_slice(&VERSION_MADE_BY.to_le_bytes());
            header.extend_from_slice(
                &if has_extra {
                    VERSION_NEEDED_ZIP64
                } else {
                    VERSION_NEEDED
                }
                .to_le_bytes(),
            );
            header.extend_from_slice(&FLAGS.to_le_bytes());
            header.extend_from_slice(&record.method.to_le_bytes());
            header.extend_from_slice(&DOS_TIME.to_le_bytes());
            header.extend_from_slice(&DOS_DATE.to_le_bytes());
            header.extend_from_slice(&record.crc32.to_le_bytes());
            let (compressed_field, size_field) = if record.zip64 {
                (u32::MAX, u32::MAX)
            } else {
                (record.compressed_size as u32, record.size as u32)
            };
            header.extend_from_slice(&compressed_field.to_le_bytes());
            header.extend_from_slice(&size_field.to_le_bytes());
            header.extend_from_slice(&(record.name.len() as u16).to_le_bytes());
            let extra_len = if has_extra { extra.len() + 4 } else { 0 };
            header.extend_from_slice(&(extra_len as u16).to_le_bytes());
            header.extend_from_slice(&0u16.to_le_bytes()); // comment length
            header.extend_from_slice(&0u16.to_le_bytes()); // disk start
            header.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
            header.extend_from_slice(&EXTERNAL_ATTRIBUTES.to_le_bytes());
            let offset_field = if offset_in_extra {
                u32::MAX
            } else {
                record.offset as u32
            };
            header.extend_from_slice(&offset_field.to_le_bytes());
            header.extend_from_slice(&record.name);
            if has_extra {
                header.extend_from_slice(&ZIP64_EXTRA_ID.to_le_bytes());
                header.extend_from_slice(&(extra.len() as u16).to_le_bytes());
                header.extend_from_slice(&extra);
            }
            self.put(&header)?;
        }
        let central_size = self.position - central_offset;
        let count = records.len() as u64;

        let zip64_end =
            count >= U16_LIMIT || central_offset >= U32_LIMIT || central_size >= U32_LIMIT;
        let mut end = Vec::with_capacity(98);
        if zip64_end {
            let zip64_eocd_offset = self.position;
            end.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
            end.extend_from_slice(&44u64.to_le_bytes());
            end.extend_from_slice(&VERSION_MADE_BY.to_le_bytes());
            end.extend_from_slice(&VERSION_NEEDED_ZIP64.to_le_bytes());
            end.extend_from_slice(&0u32.to_le_bytes()); // this disk
            end.extend_from_slice(&0u32.to_le_bytes()); // disk with the directory
            end.extend_from_slice(&count.to_le_bytes());
            end.extend_from_slice(&count.to_le_bytes());
            end.extend_from_slice(&central_size.to_le_bytes());
            end.extend_from_slice(&central_offset.to_le_bytes());

            end.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
            end.extend_from_slice(&0u32.to_le_bytes());
            end.extend_from_slice(&zip64_eocd_offset.to_le_bytes());
            end.extend_from_slice(&1u32.to_le_bytes()); // total disks
        }
        let (count16, size32, offset32) = if zip64_end {
            (u16::MAX, u32::MAX, u32::MAX)
        } else {
            (count as u16, central_size as u32, central_offset as u32)
        };
        end.extend_from_slice(&EOCD_SIG.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes());
        end.extend_from_slice(&count16.to_le_bytes());
        end.extend_from_slice(&count16.to_le_bytes());
        end.extend_from_slice(&size32.to_le_bytes());
        end.extend_from_slice(&offset32.to_le_bytes());
        end.extend_from_slice(&0u16.to_le_bytes()); // comment length
        self.put(&end)?;
        self.out.flush()?;
        Ok((self.out, self.position))
    }
}

impl<W: Write> ZipWriter<W> {
    /// Feeds `input` to a deflater and writes what it produces; returns the
    /// compressed bytes written. With [`MZFlush::Finish`] it ends the stream.
    fn deflate(
        &mut self,
        deflater: &mut CompressorOxide,
        mut input: &[u8],
        flush: MZFlush,
    ) -> io::Result<u64> {
        let mut buffer = vec![0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            let result = miniz_oxide::deflate::stream::deflate(deflater, input, &mut buffer, flush);
            let status = result
                .status
                .map_err(|e| io::Error::other(format!("deflate failed: {e:?}")))?;
            input = &input[result.bytes_consumed..];
            self.put(&buffer[..result.bytes_written])?;
            written += result.bytes_written as u64;
            let done = match flush {
                MZFlush::Finish => status == MZStatus::StreamEnd,
                _ => input.is_empty() && result.bytes_written < buffer.len(),
            };
            if done {
                return Ok(written);
            }
        }
    }
}

/// Writes content of the open entry.
impl<W: Write> Write for ZipWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut open = self
            .open
            .take()
            .ok_or_else(|| invalid("no entry is open"))?;
        let result = match open.deflater.as_mut() {
            Some(deflater) => self
                .deflate(deflater, buf, MZFlush::None)
                .map(|compressed| {
                    open.record.compressed_size += compressed;
                    buf.len()
                }),
            None => self.out.write(buf).inspect(|&written| {
                self.position += written as u64;
            }),
        };
        if let Ok(written) = result {
            open.hasher.update(&buf[..written]);
            open.record.size += written as u64;
        }
        self.open = Some(open);
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}
