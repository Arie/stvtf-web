//! An uploaded demo that came packed: gzip, or a zip with one demo in it. What comes out is cut
//! off at the most a demo may be, names are never paths, and nothing is unpacked twice.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::{Context, Result, bail};
use zip::{CompressionMethod, ZipArchive};

/// The most files a zip may list.
const MAX_ENTRIES: usize = 64;
/// The most bytes read of a zip to find what it lists: a few files' worth, so a zip that lists
/// millions is not all taken in.
const MAX_LISTING: u64 = 1 << 20;

/// Unpacks `part` in place, to at most `max` bytes. Returns whether it was packed.
pub(super) fn unpack(part: &Path, max: u64) -> Result<bool> {
    let mut file = File::open(part).context("No such upload")?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).context("Not a demo")?;
    file.rewind()?;
    let gzip = match magic {
        [0x1f, 0x8b, ..] => true,
        [b'P', b'K', 3, 4] => false,
        _ => return Ok(false),
    };
    let out = part.with_extension("unpacked");
    let copied = File::create(&out).map_err(Into::into).and_then(|mut to| {
        if gzip { copy_at_most(flate2::read::GzDecoder::new(file), &mut to, max) } else { copy_demo_in_zip(file, &mut to, max) }
    });
    if let Err(e) = copied.and_then(|()| Ok(std::fs::rename(&out, part)?)) {
        let _ = std::fs::remove_file(&out);
        return Err(e);
    }
    Ok(true)
}

/// Copies `from` to `to`, `max` bytes at most.
fn copy_at_most(from: impl Read, to: &mut File, max: u64) -> Result<()> {
    let copied = std::io::copy(&mut from.take(max + 1), to).ok().context("Could not unpack it")?;
    if copied > max {
        bail!("Over {} MB unpacked", max >> 20);
    }
    Ok(())
}

/// Copies the one demo in the zip `file` to `to`, as it unpacks. Refused: none or several,
/// encrypted, another method than stored or deflated, over `max`, too many files.
fn copy_demo_in_zip(file: File, to: &mut File, max: u64) -> Result<()> {
    let left = Cell::new(MAX_LISTING);
    let mut zip = match ZipArchive::new(Metered { file, left: &left }) {
        Ok(zip) => zip,
        Err(_) if left.get() == 0 => bail!("Too many files in it"),
        Err(_) => bail!("Not a zip"),
    };
    if zip.len() > MAX_ENTRIES {
        bail!("Too many files in it");
    }
    if zip.has_duplicate_names() {
        bail!("Not a zip");
    }
    let demos: Vec<usize> =
        zip.file_names_raw().enumerate().filter(|(_, name)| name.to_ascii_lowercase().ends_with(b".dem")).map(|(at, _)| at).collect();
    let demo = match demos[..] {
        [] => bail!("No demo in it"),
        [demo] => demo,
        _ => bail!("More than one demo in it"),
    };
    let entry = zip.by_index_data(demo)?;
    if entry.encrypted() {
        bail!("It is encrypted");
    }
    if !matches!(entry.compression(), CompressionMethod::Stored | CompressionMethod::Deflated) {
        bail!("Packed in a way not taken: zip it the usual way");
    }
    if entry.size() > max {
        bail!("Over {} MB unpacked", max >> 20);
    }
    left.set(u64::MAX);
    let unpacking = zip.by_index(demo).ok().context("Not a zip")?;
    copy_at_most(unpacking, to, max)
}

/// A file that fails a read once `left` bytes were read.
struct Metered<'a> {
    file: File,
    left: &'a Cell<u64>,
}

impl Read for Metered<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let most = usize::try_from(self.left.get()).unwrap_or(usize::MAX).min(buf.len());
        if most == 0 && !buf.is_empty() {
            return Err(std::io::Error::other("read too much of it"));
        }
        let read = self.file.read(&mut buf[..most])?;
        self.left.set(self.left.get() - read as u64);
        Ok(read)
    }
}

impl Seek for Metered<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::Write;

    use super::*;
    use crate::testing::TempDir;

    /// A zip of `files`: name, contents, method (0 stored, 8 deflated).
    pub(crate) fn zip_of(files: &[(&str, &[u8], u16)]) -> Vec<u8> {
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        for (name, plain, method) in files {
            let data = if *method == 8 {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(plain).unwrap();
                e.finish().unwrap()
            } else {
                plain.to_vec()
            };
            let at = out.len() as u32;
            let mut crc = flate2::Crc::new();
            crc.update(plain);
            let sizes = [crc.sum().to_le_bytes(), (data.len() as u32).to_le_bytes(), (plain.len() as u32).to_le_bytes()].concat();
            let common = [&[20, 0, 0, 0][..], &method.to_le_bytes(), &[0; 4], &sizes, &(name.len() as u16).to_le_bytes(), &[0, 0]].concat();
            out.extend([b"PK\x03\x04", &common[..], name.as_bytes(), &data].concat());
            dir.extend([b"PK\x01\x02\x14\x00", &common[..], &[0; 10], &at.to_le_bytes(), name.as_bytes()].concat());
        }
        let n = (files.len() as u16).to_le_bytes();
        let end =
            [b"PK\x05\x06\0\0\0\0", &n[..], &n, &(dir.len() as u32).to_le_bytes(), &(out.len() as u32).to_le_bytes(), &[0, 0]].concat();
        [out, dir, end].concat()
    }

    fn unpacked(dir: &TempDir, packed: &[u8], max: u64) -> Result<Vec<u8>> {
        let part = dir.join("x.part");
        std::fs::write(&part, packed).unwrap();
        let was = unpack(&part, max)?;
        assert!(was && !part.with_extension("unpacked").exists());
        Ok(std::fs::read(&part)?)
    }

    #[test]
    fn a_zip_or_gzip_unpacks_to_its_demo_and_a_demo_is_left_as_it_is() {
        let dir = TempDir::new("unpack");
        let demo = [b"HL2DEMO\0".as_slice(), &[7; 5000]].concat();
        for method in [0, 8] {
            let zip = zip_of(&[("readme.txt", b"hi", 8), ("Match/Demo.DEM", &demo, method)]);
            assert_eq!(unpacked(&dir, &zip, 1 << 20).unwrap(), demo);
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&demo).unwrap();
        assert_eq!(unpacked(&dir, &gz.finish().unwrap(), 1 << 20).unwrap(), demo);
        let part = dir.join("plain.part");
        std::fs::write(&part, &demo).unwrap();
        assert!(!unpack(&part, 1 << 20).unwrap());
        assert_eq!(std::fs::read(&part).unwrap(), demo);
    }

    #[test]
    fn what_unpacks_to_too_much_or_is_no_single_demo_is_refused() {
        let dir = TempDir::new("unpack-refused");
        let why = |packed: &[u8], max| unpacked(&dir, packed, max).unwrap_err().to_string();
        let big = vec![0u8; 100_000];
        // A bomb, whatever it says of its size.
        let mut bomb = zip_of(&[("a.dem", &big, 8)]);
        assert!(bomb.len() < 1000);
        assert_eq!(why(&bomb, 50_000), "Over 0 MB unpacked");
        let says = bomb.windows(4).rposition(|w| w == 100_000u32.to_le_bytes()).unwrap();
        bomb[says..says + 4].copy_from_slice(&10u32.to_le_bytes());
        assert_eq!(why(&bomb, 50_000), "Could not unpack it", "it lies about its size");
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(&big).unwrap();
        assert_eq!(why(&gz.finish().unwrap(), 50_000), "Over 0 MB unpacked");
        assert_eq!(why(&zip_of(&[("a.txt", b"x", 0)]), 1 << 20), "No demo in it");
        assert_eq!(why(&zip_of(&[("a.dem", b"x", 0), ("b.dem", b"y", 0)]), 1 << 20), "More than one demo in it");
        assert_eq!(why(&zip_of(&[("a.dem", b"x", 12)]), 1 << 20), "Packed in a way not taken: zip it the usual way");
        let many: Vec<(String, &[u8], u16)> = (0..=MAX_ENTRIES).map(|n| (format!("{n}.txt"), &b"x"[..], 0)).collect();
        let many: Vec<(&str, &[u8], u16)> = many.iter().map(|(n, d, m)| (n.as_str(), *d, *m)).collect();
        assert_eq!(why(&zip_of(&many), 1 << 20), "Too many files in it");
        // Cut short: no zip.
        let whole = zip_of(&[("a.dem", &big, 8)]);
        assert_eq!(why(&whole[..whole.len() - 30], 1 << 20), "Not a zip");
        let mut encrypted = zip_of(&[("a.dem", b"x", 0)]);
        let flag = encrypted.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap() + 8;
        encrypted[flag] |= 1;
        assert_eq!(why(&encrypted, 1 << 20), "It is encrypted");
    }

    /// `zip` with the 4 bytes after the `nth` `signature` (from the end) at `at` set to `value`.
    fn with_u32(mut zip: Vec<u8>, signature: &[u8], at: usize, value: u32) -> Vec<u8> {
        let found = zip.windows(4).rposition(|w| w == signature).unwrap() + at;
        zip[found..found + 4].copy_from_slice(&value.to_le_bytes());
        zip
    }

    #[test]
    fn a_hostile_zip_is_refused() {
        let dir = TempDir::new("unpack-hostile");
        let why = |packed: &[u8]| unpacked(&dir, packed, 1 << 20).map_or_else(|e| e.to_string(), |d| format!("{} bytes unpacked", d.len()));
        let demo = zip_of(&[("a.dem", &[7; 5000], 8)]);
        // Sizes: over the most, smaller than it is, past the end, a bad checksum.
        assert_eq!(why(&with_u32(demo.clone(), b"PK\x01\x02", 24, 2 << 20)), "Over 1 MB unpacked");
        assert_eq!(why(&with_u32(demo.clone(), b"PK\x01\x02", 24, 4999)), "Could not unpack it");
        let stored = zip_of(&[("a.dem", &[7; 5000], 0)]);
        assert_eq!(why(&with_u32(stored, b"PK\x01\x02", 20, 0x7fff_0000)), "Could not unpack it");
        assert_eq!(why(&with_u32(demo.clone(), b"PK\x01\x02", 16, 1)), "Could not unpack it");
        // Where its files are listed, past the end; more files than it lists.
        assert_eq!(why(&with_u32(demo.clone(), b"PK\x05\x06", 16, 0x7fff_0000)), "Not a zip");
        assert_eq!(why(&with_u32(demo.clone(), b"PK\x05\x06", 8, 0xffff_ffff)), "Not a zip");
        // A listing too long to take in, though of few files; one name twice.
        let long: Vec<String> = (0..20).map(|n| format!("{n}{}.txt", "x".repeat(60_000))).collect();
        let long: Vec<(&str, &[u8], u16)> = long.iter().map(|n| (n.as_str(), &b"x"[..], 0)).collect();
        assert_eq!(why(&zip_of(&long)), "Too many files in it");
        assert_eq!(why(&zip_of(&[("a.dem", b"x", 0), ("a.dem", b"y", 0)])), "Not a zip");
        // Bzip2, LZMA, Zstandard, AES: methods not taken, whatever the data.
        for method in [12, 14, 93, 99] {
            assert_eq!(why(&zip_of(&[("a.dem", b"x", method)])), "Packed in a way not taken: zip it the usual way", "{method}");
        }
        // Cut short, and big: not a zip.
        let big = zip_of(&[("a.dem", &(0..3_000_000u32).map(|n| (n * 7 % 251) as u8).collect::<Vec<_>>(), 0)]);
        assert_eq!(why(&big[..big.len() - 30]), "Not a zip");
        // A name that is a path is only a name: what comes out is the upload itself.
        assert_eq!(unpacked(&dir, &zip_of(&[("../../a.dem", b"HL2DEMO", 0)]), 1 << 20).unwrap(), b"HL2DEMO");
    }
}
