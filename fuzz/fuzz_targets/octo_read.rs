//! Reads arbitrary bytes as an `.octo` file. The reader must never panic.
//!
//! Random changes almost always break a chunk's CRC, so the reader would stop at the
//! container. Each version 2 input is read a second time with its CRCs fixed, which lets
//! the fuzzer reach the structure checks and the document.
//!
//! When the reader accepts a file, writing the document back as version 2 either fails
//! with an `OctoError` or gives a file that reads back to the same state and info, and
//! writing that again gives the same bytes. The history log stays as it is if it ends at
//! the document or cannot be read, and gets a gap otherwise.
//!
//! The log is then replayed for up to [`MAX_ENTRIES`] entries. The hashes that chain the
//! stored segments are fixed together with the CRCs.

#![no_main]

use libfuzzer_sys::fuzz_target;
use octobit_core::octo::history::{Log, Recorder};
use octobit_core::octo::{self, OctoFile, ReadOptions};
use octobit_core::{Document, LayerId};
use sha2::{Digest, Sha256};

/// Most log entries that one input replays, to keep runs short.
const MAX_ENTRIES: usize = 512;
/// A replay stops when the images of the document have more pixels than this.
const MAX_PIXELS: u64 = 1 << 22;

fuzz_target!(|data: &[u8]| {
    check(data);
    if let Some(fixed) = fix_file(data) {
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
    if let Some(log) = &info.history {
        replay(log);
        let _ = Recorder::new(&doc, &info);
    }
    let Ok(bytes) = octo::write(&doc, &info) else {
        return;
    };
    let (doc2, info2) = match octo::read(&bytes, &options) {
        Ok(OctoFile::V2(doc, info)) => (doc, info),
        Ok(_) => panic!("write did not give a version 2 file"),
        Err(err) => panic!("cannot read what write gave: {err:?}"),
    };
    // Writing crops images, so the documents can differ in empty margins. A new log ends at
    // every document with the same state.
    let mut bare = info.clone();
    bare.history = None;
    if let Ok(mut recorder) = Recorder::new(&doc, &bare) {
        let mut copy = doc.clone();
        recorder
            .save(&mut copy, &mut bare)
            .expect("nothing is missing");
        let log = bare.history.as_ref().expect("saving puts the log there");
        assert_eq!(
            log.ends_at(&doc2, &bare),
            Ok(true),
            "the document changed in a round trip"
        );
    }
    let mut same = info2.clone();
    if info2.history != info.history {
        let log = info2.history.as_ref().expect("the log is kept");
        let ends = log.ends_at(&doc2, &info2);
        assert!(ends.expect("the document was written"), "the gap is wrong");
        same.history.clone_from(&info.history);
    }
    assert_eq!(same, info, "the info changed in a round trip");
    let again = octo::write(&doc2, &info2).expect("the second write failed");
    assert_eq!(again, bytes, "write is not canonical");
}

fn replay(log: &Log) {
    let Ok(mut replay) = log.replay() else {
        return;
    };
    for _ in 0..MAX_ENTRIES {
        if !matches!(replay.advance(), Ok(Some(_))) || pixels(replay.document()) > MAX_PIXELS {
            break;
        }
    }
}

/// Counts the pixels of every cel.
fn pixels(doc: &Document) -> u64 {
    let mut layers: Vec<LayerId> = doc.roots().to_vec();
    let mut total = 0;
    while let Some(layer) = layers.pop().and_then(|id| doc.layer(id)) {
        layers.extend_from_slice(layer.children());
        let cels = (0..doc.frame_count()).filter_map(|frame| layer.cel(frame));
        total += cels
            .map(|cel| u64::from(cel.width()) * u64::from(cel.height()))
            .sum::<u64>();
    }
    total
}

/// Returns a copy of a version 2 file with fixed checksums, or `None` if the data does not
/// start like version 2 or nothing changed.
fn fix_file(data: &[u8]) -> Option<Vec<u8>> {
    if data.first() != Some(&0x89) {
        return None;
    }
    let mut out = data.to_vec();
    fix_chunks(out.get_mut(16..)?, true);
    (out != data).then_some(out)
}

/// Recomputes the CRC of every whole chunk. In a file, not in a keyframe, it first does the
/// same in stored keyframes and sets the previous hash of stored history segments.
fn fix_chunks(out: &mut [u8], file: bool) {
    let mut at = 0;
    let mut hash: Option<[u8; 32]> = None;
    // The hash of the first keyframe, over all its parts.
    let mut first = Sha256::new();
    while let Some(head) = out.get(at..at + 16) {
        let length = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let tag = [head[4], head[5], head[6], head[7]];
        let stored = head[8] == 0;
        let end = at + 16 + length;
        if end + 4 > out.len() {
            break;
        }
        if file && stored {
            let payload = &mut out[at + 16..end];
            if &tag == b"hKEY" {
                // After the step, the minor version and the flags.
                if let Some(chunks) = payload.get_mut(12..) {
                    fix_chunks(chunks, false);
                }
                if hash.is_none() {
                    first.update(&*payload);
                }
            }
            if &tag == b"hIST" {
                let before = hash.unwrap_or_else(|| first.clone().finalize().into());
                if let Some(previous) = payload.get_mut(16..48) {
                    previous.copy_from_slice(&before);
                }
                hash = Some(Sha256::digest(&*payload).into());
            }
        }
        let crc = crc32(&out[at + 4..end]);
        out[end..end + 4].copy_from_slice(&crc.to_le_bytes());
        at = end + 4;
    }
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
