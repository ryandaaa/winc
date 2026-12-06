//! Reads entries of zip archives (jars, `jmods`, `ct.sym`) without unpacking them.
//!
//! Only the central directory is read up front; an entry's bytes are read and inflated on demand.
//! Archives with data before the zip (such as `jmod` files with their 4-byte header) work because
//! offsets are taken relative to where the central directory actually is. Zip64 and encryption
//! are not supported.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Where an entry's data is.
#[derive(Debug, Clone, Copy)]
struct Entry {
    offset: u64,
    compressed: u32,
    method: u16,
}

/// An open archive: its entry names and where each one's data is.
#[derive(Debug)]
pub struct Jar {
    path: PathBuf,
    entries: HashMap<String, Entry>,
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_owned())
}

impl Jar {
    /// Opens `path` and reads its central directory.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or is not a zip archive.
    pub fn open(path: &Path) -> io::Result<Jar> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let tail_len = len.min(65_557);
        file.seek(SeekFrom::Start(len - tail_len))?;
        let mut tail = vec![0; tail_len as usize];
        file.read_exact(&mut tail)?;
        let eocd = (0..tail.len().saturating_sub(21))
            .rev()
            .find(|&i| tail[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]))
            .ok_or_else(|| bad("no end of central directory"))?;
        let cd_size = u32_at(&tail, eocd + 12).ok_or_else(|| bad("short"))? as u64;
        let cd_offset = u32_at(&tail, eocd + 16).ok_or_else(|| bad("short"))? as u64;
        let eocd_pos = len - tail_len + eocd as u64;
        let cd_pos = eocd_pos
            .checked_sub(cd_size)
            .ok_or_else(|| bad("bad size"))?;
        // Data before the archive shifts every recorded offset by the same amount.
        let base = cd_pos
            .checked_sub(cd_offset)
            .ok_or_else(|| bad("bad offset"))?;
        file.seek(SeekFrom::Start(cd_pos))?;
        let mut cd = vec![0; cd_size as usize];
        file.read_exact(&mut cd)?;
        let mut entries = HashMap::new();
        let mut at = 0;
        while cd.get(at..at + 4) == Some(&[0x50, 0x4b, 0x01, 0x02]) {
            let (
                Some(method),
                Some(compressed),
                Some(name_len),
                Some(extra),
                Some(comment),
                Some(offset),
            ) = (
                u16_at(&cd, at + 10),
                u32_at(&cd, at + 20),
                u16_at(&cd, at + 28),
                u16_at(&cd, at + 30),
                u16_at(&cd, at + 32),
                u32_at(&cd, at + 42),
            )
            else {
                break;
            };
            let name_end = at + 46 + name_len as usize;
            let Some(name) = cd.get(at + 46..name_end) else {
                break;
            };
            let name = String::from_utf8_lossy(name).into_owned();
            entries.insert(
                name,
                Entry {
                    offset: base + offset as u64,
                    compressed,
                    method,
                },
            );
            at = name_end + extra as usize + comment as usize;
        }
        Ok(Jar {
            path: path.to_owned(),
            entries,
        })
    }

    /// The path the archive was opened from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Names of all entries.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Whether the archive has an entry named `name`.
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// Reads and inflates the entry `name`; `None` when absent or unreadable.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let mut file = File::open(&self.path).ok()?;
        self.read_with(&mut file, name)
    }

    /// Like [`Jar::read`], through `file`, an open handle of this archive, so reading many entries
    /// does not reopen it each time.
    pub fn read_with(&self, file: &mut File, name: &str) -> Option<Vec<u8>> {
        let entry = *self.entries.get(name)?;
        file.seek(SeekFrom::Start(entry.offset)).ok()?;
        let mut header = [0u8; 30];
        file.read_exact(&mut header).ok()?;
        if header[..4] != [0x50, 0x4b, 0x03, 0x04] {
            return None;
        }
        let skip = u16_at(&header, 26)? as i64 + u16_at(&header, 28)? as i64;
        file.seek(SeekFrom::Current(skip)).ok()?;
        let mut raw = vec![0; entry.compressed as usize];
        file.read_exact(&mut raw).ok()?;
        match entry.method {
            0 => Some(raw),
            8 => miniz_oxide::inflate::decompress_to_vec(&raw).ok(),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a zip with stored entries, after `prefix` bytes.
    pub(crate) fn build(prefix: &[u8], files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = prefix.to_vec();
        let start = out.len();
        let mut cd = Vec::new();
        for (name, data) in files {
            let offset = (out.len() - start) as u32;
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);
            cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            cd.extend_from_slice(&[0; 6]);
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&[0; 8]);
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&[0; 12]);
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        let cd_offset = (out.len() - start) as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&[0; 6]);
        out.extend_from_slice(&(files.len() as u16).to_le_bytes());
        out.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_entries_with_and_without_a_prefix() {
        let dir = tempfile::tempdir().unwrap();
        for prefix in [&b""[..], b"JM\x01\x00"] {
            let path = dir.path().join("a.jar");
            std::fs::write(
                &path,
                build(prefix, &[("a/B.class", b"hello"), ("c.txt", b"x")]),
            )
            .unwrap();
            let jar = Jar::open(&path).unwrap();
            assert!(jar.contains("c.txt"));
            assert_eq!(jar.read("a/B.class").as_deref(), Some(&b"hello"[..]));
            assert_eq!(jar.read("missing"), None);
        }
    }
}
