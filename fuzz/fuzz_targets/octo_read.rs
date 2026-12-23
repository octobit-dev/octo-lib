//! Reads arbitrary bytes as an `.octo` file. The reader must never panic.
//!
//! Random changes almost always break a chunk's CRC, so the reader would stop at the
//! container. Each version 2 input is read a second time with its CRCs fixed, which lets
//! the fuzzer reach the structure checks and the document.
//!
//! When the reader accepts a file, writing the document back as version 2 either fails
//! with an `OctoError` or gives a file that reads back to the same document and info, and
//! writing that again gives the same bytes.

#![no_main]

use libfuzzer_sys::fuzz_target;
use octobit_core::octo::{self, OctoFile, ReadOptions};

fuzz_target!(|data: &[u8]| {
    check(data);
    if let Some(fixed) = fix_crcs(data) {
        check(&fixed);
    }
});

fn check(data: &[u8]) {
    let mut options = ReadOptions::default();
    options.allow_draft = true;
    let Ok(file) = octo::read(data, &options) else {
        return;
    };
    let (doc, info) = file.into_parts();
    let Ok(bytes) = octo::write(&doc, &info) else {
        return;
    };
    let (doc2, info2) = match octo::read(&bytes, &options) {
        Ok(OctoFile::V2(doc, info)) => (doc, info),
        Ok(_) => panic!("write did not give a version 2 file"),
        Err(err) => panic!("cannot read what write gave: {err:?}"),
    };
    assert_eq!(doc2, doc, "the document changed in a round trip");
    assert_eq!(info2, info, "the info changed in a round trip");
    let again = octo::write(&doc2, &info2).expect("the second write failed");
    assert_eq!(again, bytes, "write is not canonical");
}

/// Returns a copy of a version 2 file with the CRC of every whole chunk recomputed, or
/// `None` if the data does not start like version 2 or nothing changed.
fn fix_crcs(data: &[u8]) -> Option<Vec<u8>> {
    if data.first() != Some(&0x89) {
        return None;
    }
    let mut out = data.to_vec();
    let mut at = 16;
    while let Some(head) = out.get(at..at + 16) {
        let length = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let end = at + 16 + length;
        if end + 4 > out.len() {
            break;
        }
        let crc = crc32(&out[at + 4..end]);
        out[end..end + 4].copy_from_slice(&crc.to_le_bytes());
        at = end + 4;
    }
    (out != data).then_some(out)
}

/// CRC-32 as in PNG and zlib, bit by bit: inputs are small.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}
