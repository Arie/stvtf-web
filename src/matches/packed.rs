//! A match's lines, packed: zstd, written here; gzip too is read, as files from before hold it
//! (a demo's kept output, a live recording's file).

use std::io::{Read, Write};

use anyhow::{Result, bail};

/// The zstd level: most of the size win at little CPU (about a quarter of gzip's time, and
/// smaller).
const LEVEL: i32 = 3;

const GZIP: [u8; 2] = [0x1f, 0x8b];
const ZSTD: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// `plain`, packed.
#[cfg(test)]
pub(crate) fn pack(plain: &[u8]) -> Result<Vec<u8>> {
    Ok(zstd::bulk::compress(plain, LEVEL)?)
}

/// Packs what is written to it; `finish` gives the packed bytes.
pub(crate) fn packer() -> Result<zstd::stream::Encoder<'static, Vec<u8>>> {
    Ok(zstd::stream::Encoder::new(Vec::new(), LEVEL)?)
}

/// What `packed` holds, all of it: zstd, or gzip.
pub(crate) fn unpacked(packed: &[u8]) -> Result<Box<dyn Read + '_>> {
    if packed.starts_with(&GZIP) {
        return Ok(Box::new(flate2::read::MultiGzDecoder::new(packed)));
    }
    Ok(Box::new(zstd::stream::Decoder::new(packed)?))
}

/// The first member of `packed` (a file of them, one after another) as text, and how many bytes
/// it takes: a zstd frame, or a gzip member. An error for one that is torn or neither.
pub(crate) fn member(packed: &[u8]) -> Result<(String, usize)> {
    let mut text = String::new();
    if packed.starts_with(&GZIP) {
        let mut member = flate2::bufread::GzDecoder::new(packed);
        member.read_to_string(&mut text)?;
        return Ok((text, packed.len() - member.into_inner().len()));
    }
    if !packed.starts_with(&ZSTD) {
        bail!("neither zstd nor gzip");
    }
    let Ok(taken) = zstd::zstd_safe::find_frame_compressed_size(packed) else { bail!("a torn zstd frame") };
    zstd::stream::Decoder::new(&packed[..taken])?.read_to_string(&mut text)?;
    Ok((text, taken))
}

/// `text`, packed as one member.
pub(crate) fn pack_lines<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Vec<u8>> {
    let mut to = packer()?;
    for line in lines {
        to.write_all(line.as_bytes())?;
        to.write_all(b"\n")?;
    }
    Ok(to.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gzipped(text: &str) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(text.as_bytes()).unwrap();
        gz.finish().unwrap()
    }

    fn all(packed: &[u8]) -> String {
        let mut text = String::new();
        unpacked(packed).unwrap().read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn what_is_packed_reads_back_and_gzip_from_before_still_does() {
        assert_eq!(all(&pack(b"a\nb\n").unwrap()), "a\nb\n");
        assert_eq!(all(&pack_lines(["a", "b"].into_iter()).unwrap()), "a\nb\n");
        assert_eq!(all(&gzipped("a\nb\n")), "a\nb\n");
    }

    #[test]
    fn a_file_of_members_is_read_one_by_one_whichever_each_is() {
        // A live recording's file begun by a process that wrote gzip, gone on with by this one.
        let file = [gzipped("one\n"), pack(b"two\n").unwrap(), gzipped("three\n")].concat();
        assert_eq!(all(&[pack(b"two\n").unwrap(), pack(b"four\n").unwrap()].concat()), "two\nfour\n", "frames one after another");
        let (mut at, mut read) = (0, Vec::new());
        while at < file.len() {
            let (text, taken) = member(&file[at..]).unwrap();
            read.push(text);
            at += taken;
        }
        assert_eq!(read, ["one\n", "two\n", "three\n"]);
        // Torn at its end, or not a member at all: an error, and nothing taken.
        assert!(member(&file[..file.len() - 3][gzipped("one\n").len() + pack(b"two\n").unwrap().len()..]).is_err());
        let torn = pack(b"two\n").unwrap();
        assert!(member(&torn[..torn.len() - 2]).is_err());
        assert!(member(b"plain").is_err());
    }
}
