//! Reads a zip archive as base/node/zip.ts does through yauzl: stored and deflated entries, CRC checked, and
//! `extract` with its `sourcePath` filter and the check that keeps entries inside the target folder.

use std::io::{Read, Write};
use std::path::{Component, Path};

use anyhow::{Context, bail};

pub struct Entry {
    pub name: String,
    /// yauzl's `modeFromEntry`: the Unix permission bits, 0o644 when the archive stores none.
    pub mode: u32,
    method: u16,
    crc: u32,
    compressed_size: usize,
    size: usize,
    header_offset: usize,
}

pub struct Archive {
    bytes: Vec<u8>,
    pub entries: Vec<Entry>,
}

const END_OF_CENTRAL_DIRECTORY: u32 = 0x0605_4b50;
const CENTRAL_DIRECTORY_HEADER: u32 = 0x0201_4b50;
const LOCAL_FILE_HEADER: u32 = 0x0403_4b50;
const ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR: u32 = 0x0706_4b50;
const ZIP64_END_OF_CENTRAL_DIRECTORY: u32 = 0x0606_4b50;
const ZIP64_EXTENDED_INFORMATION: u16 = 0x0001;

/// Maximum uncompressed size of an entry buffered by `read`.
pub(crate) const MAX_READ_SIZE: usize = 64 << 20;

impl Archive {
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn open(bytes: Vec<u8>) -> anyhow::Result<Archive> {
        // The end record is 22 bytes plus a comment of at most 65535.
        let search_from = bytes.len().saturating_sub(22 + 0xFFFF);
        let end = (search_from..bytes.len().saturating_sub(21)).rev().find(|&at| u32_at(&bytes, at) == END_OF_CENTRAL_DIRECTORY).context("end of central directory record signature not found")?;
        let mut count = u16_at(&bytes, end + 10) as usize;
        let mut at = u32_at(&bytes, end + 16) as usize;
        // yauzl reads the zip64 records only when one of these two fields is saturated.
        if count == 0xFFFF || at == 0xFFFF_FFFF {
            if end < 20 || u32_at(&bytes, end - 20) != ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR {
                bail!("invalid zip64 end of central directory locator signature");
            }
            let record = u64_at(&bytes, end - 20 + 8);
            if record.saturating_add(56) > bytes.len() || u32_at(&bytes, record) != ZIP64_END_OF_CENTRAL_DIRECTORY {
                bail!("invalid zip64 end of central directory record signature");
            }
            count = u64_at(&bytes, record + 32);
            at = u64_at(&bytes, record + 48);
        }
        // Each central directory header takes at least 46 bytes: a forged count cannot reserve more.
        let mut entries = Vec::with_capacity(count.min(bytes.len() / 46));
        for _ in 0..count {
            if at.saturating_add(46) > bytes.len() || u32_at(&bytes, at) != CENTRAL_DIRECTORY_HEADER {
                bail!("invalid central directory file header signature");
            }
            let flags = u16_at(&bytes, at + 8);
            if flags & 1 != 0 {
                bail!("encrypted entries are not supported");
            }
            let name_length = u16_at(&bytes, at + 28) as usize;
            let extra_length = u16_at(&bytes, at + 30) as usize;
            let comment_length = u16_at(&bytes, at + 32) as usize;
            let external_attributes = u32_at(&bytes, at + 38);
            let name = bytes.get(at + 46..at + 46 + name_length).context("entry name past the end of the archive")?;
            let unix_mode = match external_attributes >> 16 {
                0 => 0o100644,
                mode => mode,
            };
            let name = String::from_utf8_lossy(name).into_owned();
            let mut size = u32_at(&bytes, at + 24) as usize;
            let mut compressed_size = u32_at(&bytes, at + 20) as usize;
            let mut header_offset = u32_at(&bytes, at + 42) as usize;
            if size == 0xFFFF_FFFF || compressed_size == 0xFFFF_FFFF || header_offset == 0xFFFF_FFFF {
                let extra = bytes.get(at + 46 + name_length..at + 46 + name_length + extra_length).context("extra field past the end of the archive")?;
                let mut fields = zip64_extended_information(extra).context("expected zip64 extended information extra field")?.chunks_exact(8);
                for (value, what) in [(&mut size, "uncompressed size"), (&mut compressed_size, "compressed size"), (&mut header_offset, "relative offset of local header")] {
                    if *value == 0xFFFF_FFFF {
                        let field = fields.next().with_context(|| format!("zip64 extended information extra field does not include {what}"))?;
                        *value = u64_at(field, 0);
                    }
                }
            }
            entries.push(Entry { name, mode: unix_mode & 0o777, method: u16_at(&bytes, at + 10), crc: u32_at(&bytes, at + 16), compressed_size, size, header_offset });
            at += 46 + name_length + extra_length + comment_length;
        }
        Ok(Archive { bytes, entries })
    }

    pub fn entry(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    pub fn read(&self, entry: &Entry) -> anyhow::Result<Vec<u8>> {
        if entry.size > MAX_READ_SIZE {
            bail!("entry too large to read into memory: {}", entry.name);
        }
        let mut contents = Vec::new();
        self.copy(entry, &mut contents)?;
        Ok(contents)
    }

    /// Writes the entry's contents to `out` and returns their size, once it and the CRC match the central directory.
    /// As yauzl's `validateEntrySizes`, inflating stops one byte past the declared size, so a longer stream fails there.
    pub fn copy(&self, entry: &Entry, out: &mut impl Write) -> anyhow::Result<u64> {
        let at = entry.header_offset;
        if at.saturating_add(30) > self.bytes.len() || u32_at(&self.bytes, at) != LOCAL_FILE_HEADER {
            bail!("invalid local file header signature: {}", entry.name);
        }
        let start = at + 30 + u16_at(&self.bytes, at + 26) as usize + u16_at(&self.bytes, at + 28) as usize;
        let data = self.bytes.get(start..start.saturating_add(entry.compressed_size)).with_context(|| format!("{} runs past the end of the archive", entry.name))?;
        let mut stored = data;
        let mut deflated;
        let contents: &mut dyn Read = match entry.method {
            0 => &mut stored,
            8 => {
                deflated = flate2::read::DeflateDecoder::new(data);
                &mut deflated
            }
            method => bail!("unsupported compression method {method}: {}", entry.name),
        };
        let mut contents = flate2::CrcReader::new(contents);
        let size = std::io::copy(&mut (&mut contents).take(entry.size as u64), out).with_context(|| format!("copying {}", entry.name))?;
        if contents.read(&mut [0])? != 0 {
            bail!("{} inflates past its declared size", entry.name);
        }
        if size != entry.size as u64 || contents.crc().sum() != entry.crc {
            bail!("invalid CRC or size: {}", entry.name);
        }
        Ok(size)
    }

    /// zip.ts `extract`: the entries under `source_path/` written into `target`, without that prefix. An empty
    /// source path selects the archive root. Nothing is
    /// written through a link on the disk that leads out of `target` (`inside`).
    pub fn extract(&self, source_path: &str, target: &Path) -> anyhow::Result<()> {
        let prefix = if source_path.is_empty() { String::new() } else { format!("{source_path}/") };
        std::fs::create_dir_all(target)?;
        let root = target.canonicalize()?;
        for entry in &self.entries {
            // `zip -r` writes the source folder itself as an entry, which names the target.
            let Some(file_name) = entry.name.strip_prefix(&prefix).filter(|name| !name.is_empty()) else { continue };
            if Path::new(file_name).components().any(|component| !matches!(component, Component::Normal(_) | Component::CurDir)) {
                bail!("Error extracting {file_name}. Invalid file.");
            }
            if file_name.ends_with('/') {
                crate::inside::folder(&root, Path::new(file_name))?;
                continue;
            }
            let path = crate::inside::file(&root, Path::new(file_name))?;
            let mut file = std::fs::File::create_new(&path)?;
            if let Err(error) = self.copy(entry, &mut file) {
                drop(file);
                std::fs::remove_file(&path).with_context(|| format!("removing {} after {error}", path.display()))?;
                return Err(error);
            }
            #[cfg(unix)]
            std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(entry.mode))?;
            // libuv's open on Windows keeps only the owner write bit of the mode, as the read-only attribute.
            #[cfg(windows)]
            if entry.mode & 0o200 == 0 {
                let mut permissions = std::fs::metadata(&path)?.permissions();
                permissions.set_readonly(true);
                std::fs::set_permissions(&path, permissions)?;
            }
        }
        Ok(())
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_at(bytes: &[u8], at: usize) -> usize {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes")) as usize
}

/// The data of the extra field with id 0x0001, as yauzl's `extraFields` find it.
fn zip64_extended_information(mut extra: &[u8]) -> Option<&[u8]> {
    while extra.len() >= 4 {
        let (id, length) = (u16_at(extra, 0), u16_at(extra, 2) as usize);
        let data = extra.get(4..4 + length)?;
        if id == ZIP64_EXTENDED_INFORMATION {
            return Some(data);
        }
        extra = &extra[4 + length..];
    }
    None
}

/// Writes a stored zip, for tests of the readers of VSIX files.
#[cfg(any(test, feature = "test-support"))]
pub fn write_stored(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, contents) in files {
        let mut crc = flate2::Crc::new();
        crc.update(contents);
        let offset = out.len() as u32;
        let fields = |out: &mut Vec<u8>| {
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
        };
        out.extend_from_slice(&LOCAL_FILE_HEADER.to_le_bytes());
        fields(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(contents);
        central.extend_from_slice(&CENTRAL_DIRECTORY_HEADER.to_le_bytes());
        central.extend_from_slice(&[20, 3]);
        fields(&mut central);
        central.extend_from_slice(&[0; 6]);
        central.extend_from_slice(&(0o100755u32 << 16).to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-entry archive whose only deflated entry declares `declared_size` as its uncompressed size, which need not
    /// be what `payload` inflates to, so a decompression bomb can be built.
    fn write_deflated(name: &str, payload: &[u8], declared_size: usize) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(payload).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut crc = flate2::Crc::new();
        crc.update(payload);
        let fields = |out: &mut Vec<u8>| {
            out.extend_from_slice(&[20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
            out.extend_from_slice(&(declared_size as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
        };
        let mut out = LOCAL_FILE_HEADER.to_le_bytes().to_vec();
        fields(&mut out);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&compressed);
        let central_offset = out.len() as u32;
        let mut central = CENTRAL_DIRECTORY_HEADER.to_le_bytes().to_vec();
        central.extend_from_slice(&[20, 3]);
        fields(&mut central);
        central.extend_from_slice(&[0; 6]);
        central.extend_from_slice(&(0o100644u32 << 16).to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&central);
        out.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_a_deflated_entry() {
        let payload = b"the quick brown fox jumps over the lazy dog".repeat(64);
        let archive = Archive::open(write_deflated("extension/package.json", &payload, payload.len())).unwrap();
        assert_eq!(archive.read(archive.entry("extension/package.json").unwrap()).unwrap(), payload);
    }

    #[test]
    fn reads_and_extracts_the_source_path() {
        let bytes = write_stored(&[("extension.vsixmanifest", b"<x/>"), ("extension/", b""), ("extension/package.json", b"{}"), ("extension/bin/", b""), ("extension/bin/tool", b"run")]);
        let archive = Archive::open(bytes).unwrap();
        assert_eq!(archive.read(archive.entry("extension/package.json").unwrap()).unwrap(), b"{}");
        let dir = std::env::temp_dir().join(format!("zip-extract-{}", std::process::id()));
        archive.extract("extension", &dir).unwrap();
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join("bin/tool")).unwrap().permissions());
        let listed = (dir.join("package.json").is_file(), dir.join("extension.vsixmanifest").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(listed, (true, false));
        #[cfg(unix)]
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn refuses_entries_outside_the_target() {
        let archive = Archive::open(write_stored(&[("extension/../../escape", b"x")])).unwrap();
        let target = std::env::temp_dir().join(format!("zip-escape-{}", std::process::id()));
        let error = archive.extract("extension", &target).unwrap_err();
        std::fs::remove_dir_all(&target).unwrap();
        assert_eq!(error.to_string(), "Error extracting ../../escape. Invalid file.");
    }

    #[cfg(unix)]
    #[test]
    fn writes_nothing_through_a_link_on_the_disk_that_leads_out() {
        let root = std::env::temp_dir().join(format!("zip-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (target, outside) = (root.join("target"), root.join("outside"));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, target.join("lib")).unwrap();
        std::fs::write(outside.join("victim"), "kept").unwrap();
        std::os::unix::fs::symlink(outside.join("victim"), target.join("server")).unwrap();
        let archive = Archive::open(write_stored(&[("extension/server", b"replaced"), ("extension/lib/escape", b"x")])).unwrap();
        let error = archive.extract("extension", &target).unwrap_err().to_string();
        let canonical = target.canonicalize().unwrap();
        let written = (std::fs::read_to_string(target.join("server")).unwrap(), std::fs::read_to_string(outside.join("victim")).unwrap(), outside.join("escape").exists());
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(error, format!("{} leads outside {}.", canonical.join("lib").display(), canonical.display()));
        assert_eq!(written, ("replaced".to_owned(), "kept".to_owned(), false));
    }

    #[test]
    fn reads_zip64_records_and_extended_information() {
        let (name, contents) = (b"extension/a", b"zip64");
        let mut crc = flate2::Crc::new();
        crc.update(contents);
        let mut bytes = LOCAL_FILE_HEADER.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&crc.sum().to_le_bytes());
        bytes.extend_from_slice(&[5, 0, 0, 0, 5, 0, 0, 0, name.len() as u8, 0, 0, 0]);
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(contents);
        let central_offset = bytes.len() as u64;
        bytes.extend_from_slice(&CENTRAL_DIRECTORY_HEADER.to_le_bytes());
        bytes.extend_from_slice(&[45, 3, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&crc.sum().to_le_bytes());
        bytes.extend_from_slice(&[0xFF; 8]);
        bytes.extend_from_slice(&[name.len() as u8, 0, 28, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        bytes.extend_from_slice(&[0xFF; 4]);
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&[1, 0, 24, 0]);
        for value in [5u64, 5, 0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let central_size = bytes.len() as u64 - central_offset;
        let record = bytes.len() as u64;
        bytes.extend_from_slice(&ZIP64_END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        bytes.extend_from_slice(&44u64.to_le_bytes());
        bytes.extend_from_slice(&[45, 3, 45, 0]);
        bytes.extend_from_slice(&[0; 8]);
        for value in [1u64, 1, central_size, central_offset] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&ZIP64_END_OF_CENTRAL_DIRECTORY_LOCATOR.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&record.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&END_OF_CENTRAL_DIRECTORY.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.extend_from_slice(&[0xFF; 12]);
        bytes.extend_from_slice(&[0; 2]);
        let archive = Archive::open(bytes).unwrap();
        assert_eq!(archive.read(archive.entry("extension/a").unwrap()).unwrap(), contents);
    }

    #[test]
    fn detects_corruption() {
        let mut bytes = write_stored(&[("extension/a", b"abc")]);
        let at = bytes.windows(3).position(|window| window == b"abc").unwrap();
        bytes[at] = b'x';
        let archive = Archive::open(bytes).unwrap();
        assert!(archive.read(&archive.entries[0]).is_err());
        let target = std::env::temp_dir().join(format!("zip-corrupt-{}", std::process::id()));
        assert!(archive.extract("extension", &target).is_err());
        assert!(!target.join("a").exists());
        std::fs::remove_dir(target).unwrap();
    }

    /// One entry whose central directory says `stream` is deflated and inflates to `size` bytes with `crc`.
    fn deflated(stream: &[u8], size: usize, crc: u32) -> Archive {
        let mut bytes = write_stored(&[("extension/a", stream)]);
        let at = bytes.windows(4).rposition(|window| window == CENTRAL_DIRECTORY_HEADER.to_le_bytes()).unwrap();
        bytes[at + 10..at + 12].copy_from_slice(&8u16.to_le_bytes());
        bytes[at + 16..at + 20].copy_from_slice(&crc.to_le_bytes());
        bytes[at + 24..at + 28].copy_from_slice(&(size as u32).to_le_bytes());
        Archive::open(bytes).unwrap()
    }

    #[test]
    fn stops_inflating_one_byte_past_the_declared_size() {
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&[0; 1 << 20]).unwrap();
        encoder.flush().unwrap();
        // A megabyte of zeros, then a block no inflater accepts: only a read that stops early fails on the size.
        let mut stream = encoder.get_ref().clone();
        stream.extend_from_slice(&[0xFF; 4]);
        let archive = deflated(&stream, 3, 0);
        assert_eq!(archive.read(&archive.entries[0]).unwrap_err().to_string(), "extension/a inflates past its declared size");
    }

    #[test]
    fn reads_no_entry_over_the_limit_into_memory_but_extracts_it() {
        let zeros = vec![0; MAX_READ_SIZE + 1];
        let mut crc = flate2::Crc::new();
        crc.update(&zeros);
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&zeros).unwrap();
        let archive = deflated(&encoder.finish().unwrap(), zeros.len(), crc.sum());
        assert_eq!(archive.read(&archive.entries[0]).unwrap_err().to_string(), "entry too large to read into memory: extension/a");
        let dir = std::env::temp_dir().join(format!("zip-large-{}", std::process::id()));
        archive.extract("extension", &dir).unwrap();
        let written = std::fs::metadata(dir.join("a")).unwrap().len();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(written, zeros.len() as u64);
    }
}
