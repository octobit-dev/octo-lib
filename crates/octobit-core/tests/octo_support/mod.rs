//! Helpers for tests of `.octo` version 2 files: split a file into chunks, change them and
//! join them again with correct CRCs.

#![allow(dead_code)]

use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

/// A chunk as the file stores it.
#[derive(Debug, Clone)]
pub struct RawChunk {
    pub tag: [u8; 4],
    pub codec: u8,
    pub raw_len: u32,
    pub stored: Vec<u8>,
}

impl RawChunk {
    /// A stored chunk.
    pub fn new(tag: &[u8; 4], payload: &[u8]) -> Self {
        Self {
            tag: *tag,
            codec: 0,
            raw_len: payload.len() as u32,
            stored: payload.to_vec(),
        }
    }

    /// Returns the raw payload, or the stored bytes if they do not inflate.
    pub fn payload(&self) -> Vec<u8> {
        match self.codec {
            1 => {
                let mut out = Vec::new();
                match ZlibDecoder::new(&self.stored[..])
                    .take(1 << 22)
                    .read_to_end(&mut out)
                {
                    Ok(_) => out,
                    Err(_) => self.stored.clone(),
                }
            }
            _ => self.stored.clone(),
        }
    }

    /// Replaces the payload, keeping the codec.
    pub fn set_payload(&mut self, payload: &[u8]) {
        self.raw_len = payload.len() as u32;
        self.stored = match self.codec {
            1 => deflate(payload),
            _ => payload.to_vec(),
        };
    }

    /// Changes the payload, keeping the codec.
    pub fn edit(&mut self, f: impl FnOnce(&mut Vec<u8>)) {
        let mut payload = self.payload();
        f(&mut payload);
        self.set_payload(&payload);
    }
}

pub fn deflate(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::new(6));
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// Splits a well-formed file into its header and chunks.
pub fn split(bytes: &[u8]) -> ([u8; 16], Vec<RawChunk>) {
    let header: [u8; 16] = bytes[..16].try_into().unwrap();
    let mut chunks = Vec::new();
    let mut at = 16;
    while at < bytes.len() {
        let length = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        chunks.push(RawChunk {
            tag: bytes[at + 4..at + 8].try_into().unwrap(),
            codec: bytes[at + 8],
            raw_len: u32::from_le_bytes(bytes[at + 12..at + 16].try_into().unwrap()),
            stored: bytes[at + 16..at + 16 + length].to_vec(),
        });
        at += 20 + length;
    }
    (header, chunks)
}

/// Joins a header and chunks into a file, with correct CRCs.
pub fn join(header: &[u8; 16], chunks: &[RawChunk]) -> Vec<u8> {
    let mut out = header.to_vec();
    for chunk in chunks {
        out.extend_from_slice(&(chunk.stored.len() as u32).to_le_bytes());
        let start = out.len();
        out.extend_from_slice(&chunk.tag);
        out.extend_from_slice(&[chunk.codec, 0, 0, 0]);
        out.extend_from_slice(&chunk.raw_len.to_le_bytes());
        out.extend_from_slice(&chunk.stored);
        let crc = crc32fast::hash(&out[start..]);
        out.extend_from_slice(&crc.to_le_bytes());
    }
    out
}

/// Returns the first chunk of a type.
pub fn find<'a>(chunks: &'a mut [RawChunk], tag: &[u8; 4]) -> &'a mut RawChunk {
    chunks.iter_mut().find(|c| &c.tag == tag).unwrap()
}
