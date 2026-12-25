//! The container: header, chunks, CRC-32 and codecs (spec/octo.md, section 3), and cursors
//! over little-endian fields.

use std::borrow::Cow;

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use super::super::{Limit, OctoError};
use super::{MAX_NAME, MAX_TEXT};
use crate::Rgba8;
use crate::memory::{self, OutOfMemory, room};

pub(super) type Tag = [u8; 4];

/// The first 9 bytes of a version 2 file.
const SIGNATURE: [u8; 9] = *b"\x89OCTO\r\n\x1a\n";
const MAJOR: u8 = 2;
/// The minor version this library writes.
pub(super) const MINOR: u16 = 0;
/// Header flag bit 0: the file is a draft.
const FLAG_DRAFT: u32 = 1;
pub(super) const HEADER_LEN: usize = 16;
/// Bytes of a chunk around its payload: length, type, codec, reserved, raw length and CRC.
pub(super) const CHUNK_OVERHEAD: usize = 20;
/// Longest raw payload of a chunk, 256 MiB.
pub(super) const MAX_RAW: usize = 256 << 20;
/// Most chunks in a file, 4 Mi.
pub(super) const MAX_CHUNKS: usize = 4 << 20;
const CODEC_STORED: u8 = 0;
const CODEC_ZLIB: u8 = 1;
/// The zlib level of codec 1 (spec/octo.md, section 7).
const LEVEL: u32 = 6;
/// What a compressor allocates, about 313 KiB, with room to spare.
const DEFLATER: usize = 384 << 10;
/// Deflate expands data at most about 1032 times, so a payload this many times its stored
/// length is reserved up front, and never more than its raw length.
const MAX_RATIO: usize = 1032;

/// Why a payload that is too short is malformed.
const ENDS_EARLY: &str = "the payload ends before its fields";

/// Returns whether a chunk is critical: its first letter is uppercase.
pub(super) fn is_critical(tag: Tag) -> bool {
    tag[0].is_ascii_uppercase()
}

/// A chunk as it is in the file, before decompression.
#[derive(Debug, Clone, Copy)]
pub(super) struct Chunk<'a> {
    pub(super) tag: Tag,
    codec: u8,
    raw_len: u32,
    stored: &'a [u8],
}

impl<'a> Chunk<'a> {
    /// Returns whether the codec is one this library decodes.
    pub(super) fn has_known_codec(&self) -> bool {
        matches!(self.codec, CODEC_STORED | CODEC_ZLIB)
    }

    /// Returns the length of the raw payload that the chunk claims.
    pub(super) fn raw_len(&self) -> usize {
        self.raw_len as usize
    }

    /// Returns whether the chunk has an empty payload, stored without compression.
    pub(super) fn is_empty(&self) -> bool {
        self.codec == CODEC_STORED && self.raw_len == 0 && self.stored.is_empty()
    }

    /// Returns the raw payload: the stored bytes, or the inflated ones for codec 1.
    pub(super) fn payload(&self) -> Result<Cow<'a, [u8]>, OctoError> {
        let raw_len = self.raw_len as usize;
        if raw_len > MAX_RAW {
            return Err(OctoError::Limit(Limit::ChunkLength));
        }
        match self.codec {
            CODEC_STORED if self.stored.len() == raw_len => Ok(Cow::Borrowed(self.stored)),
            CODEC_STORED => Err(OctoError::Malformed {
                chunk: self.tag,
                reason: "a stored payload differs from its raw length",
            }),
            CODEC_ZLIB => match inflate(self.stored, raw_len)? {
                Some(payload) => Ok(Cow::Owned(payload)),
                None => Err(OctoError::Zlib(self.tag)),
            },
            codec => Err(OctoError::UnsupportedValue {
                chunk: self.tag,
                field: "codec",
                value: u32::from(codec),
            }),
        }
    }

    /// Returns the first bytes of the raw payload without inflating the rest. Only
    /// [`payload`](Self::payload) checks that the rest is sound.
    pub(super) fn start<const N: usize>(&self) -> Result<[u8; N], OctoError> {
        let mut out = [0; N];
        let short = OctoError::Malformed {
            chunk: self.tag,
            reason: ENDS_EARLY,
        };
        match self.codec {
            CODEC_STORED => {
                out = *self.stored.first_chunk().ok_or(short)?;
            }
            CODEC_ZLIB => {
                room(&[])?;
                let mut inflater = Decompress::new(true);
                let mut filled = 0;
                while filled < N {
                    let (read, room) = (inflater.total_in() as usize, out.get_mut(filled..));
                    let input = self.stored.get(read..).unwrap_or_default();
                    let status =
                        inflater.decompress(input, room.unwrap_or_default(), FlushDecompress::None);
                    let now = inflater.total_out() as usize;
                    // No input is left, or the stream ends or breaks early.
                    if status.is_err() || now == filled {
                        return Err(short);
                    }
                    filled = now;
                }
            }
            _ => {
                self.payload()?;
            }
        }
        Ok(out)
    }

    /// Returns the payload as fields to read. Strings have no room until
    /// [`Fields::with_strings`] gives them some, so a caller that forgets it fails on the
    /// first string that is not empty instead of reading strings that count nowhere.
    pub(super) fn fields<'b>(&self, payload: &'b [u8]) -> Fields<'b> {
        Fields::new(self.tag, payload)
    }

    /// Returns a copy of the chunk as it is stored.
    pub(super) fn to_stored(self) -> Result<OutChunk, OutOfMemory> {
        Ok(OutChunk {
            tag: self.tag,
            codec: self.codec,
            raw_len: self.raw_len,
            stored: memory::copy(self.stored)?,
        })
    }
}

/// The chunks of a version 2 file, in order.
pub(super) struct Chunks<'a> {
    bytes: &'a [u8],
    /// Offset of the next chunk.
    at: usize,
    count: usize,
    /// Most chunks in the file.
    max: usize,
    /// Whether the header has the draft flag.
    pub(super) draft: bool,
}

impl<'a> Chunks<'a> {
    /// Checks the header and returns the chunks after it.
    pub(super) fn open(bytes: &'a [u8], max: usize) -> Result<Self, OctoError> {
        let signature = bytes.get(..SIGNATURE.len()).unwrap_or(bytes);
        if !SIGNATURE.starts_with(signature) {
            return Err(OctoError::NotOcto);
        }
        let Some(header) = bytes.get(..HEADER_LEN) else {
            return Err(OctoError::Truncated);
        };
        let mut fields = Fields {
            tag: *b"    ",
            bytes: header.get(SIGNATURE.len()..).unwrap_or_default(),
            strings: 0,
        };
        let major = fields.u8()?;
        if major != MAJOR {
            return Err(OctoError::UnsupportedVersion(u16::from(major)));
        }
        // Readers open every minor version of their major version.
        let _minor = fields.u16()?;
        let flags = fields.u32()?;
        Ok(Self {
            bytes,
            at: HEADER_LEN,
            count: 0,
            max,
            draft: flags & FLAG_DRAFT != 0,
        })
    }

    /// Returns the chunks of a stream without a file header, as a history keyframe holds, at
    /// most `max` of them.
    pub(super) fn nested(bytes: &'a [u8], max: usize) -> Self {
        Self {
            bytes,
            at: 0,
            count: 0,
            max,
            draft: false,
        }
    }

    /// Returns the next chunk after checking its type and CRC, or [`OctoError::Truncated`]
    /// at the end of the data.
    pub(super) fn next_chunk(&mut self) -> Result<Chunk<'a>, OctoError> {
        let rest = self.bytes.get(self.at..).unwrap_or_default();
        let mut fields = Fields {
            tag: *b"    ",
            bytes: rest,
            strings: 0,
        };
        let (Ok(length), Ok(tag)) = (fields.u32(), fields.array::<4>()) else {
            return Err(OctoError::Truncated);
        };
        if !tag.iter().all(u8::is_ascii_alphabetic) {
            return Err(OctoError::InvalidChunkType(tag));
        }
        let size = (length as usize)
            .checked_add(CHUNK_OVERHEAD)
            .ok_or(OctoError::Truncated)?;
        let Some(chunk) = rest.get(..size) else {
            return Err(OctoError::Truncated);
        };
        let (checked, crc) = chunk.split_at(size - 4);
        let crc = <[u8; 4]>::try_from(crc).map_err(|_| OctoError::Truncated)?;
        if crc32(checked.get(4..).unwrap_or_default()) != u32::from_le_bytes(crc) {
            return Err(OctoError::Crc(tag));
        }
        self.count += 1;
        if self.count > self.max {
            return Err(OctoError::Limit(Limit::Chunks));
        }
        self.at += size;
        let mut fields = Fields {
            tag,
            bytes: checked.get(8..).unwrap_or_default(),
            strings: 0,
        };
        let codec = fields.u8()?;
        let _reserved = fields.take(3)?;
        let raw_len = fields.u32()?;
        Ok(Chunk {
            tag,
            codec,
            raw_len,
            stored: fields.bytes,
        })
    }

    /// Returns whether no data is left.
    pub(super) fn is_at_end(&self) -> bool {
        self.at == self.bytes.len()
    }

    /// Checks that nothing follows the last chunk read.
    pub(super) fn finish(&self) -> Result<(), OctoError> {
        if self.is_at_end() {
            Ok(())
        } else {
            Err(OctoError::Malformed {
                chunk: *b"OEND",
                reason: "data follows the end of the file",
            })
        }
    }
}

/// Inflates a zlib stream that must fill exactly `raw_len` bytes and end with the stored
/// payload. Returns `None` otherwise.
fn inflate(stored: &[u8], raw_len: usize) -> Result<Option<Vec<u8>>, OutOfMemory> {
    // One byte more than the raw length shows a stream that is too long.
    let limit = raw_len.saturating_add(1);
    let mut out: Vec<u8> = Vec::new();
    room(&[])?;
    let mut inflater = Decompress::new(true);
    loop {
        if out.len() == out.capacity() {
            if out.capacity() >= limit {
                return Ok(None);
            }
            let guess = stored.len().saturating_mul(MAX_RATIO).saturating_add(64);
            let target = guess.max(out.capacity().saturating_mul(2)).min(limit);
            out.try_reserve_exact(target - out.len())
                .map_err(|_| OutOfMemory)?;
        }
        // The stream reads from `stored`, so its position fits.
        let consumed = inflater.total_in() as usize;
        let before = (inflater.total_in(), out.len());
        let input = stored.get(consumed..).unwrap_or_default();
        let Ok(status) = inflater.decompress_vec(input, &mut out, FlushDecompress::Finish) else {
            return Ok(None);
        };
        if status == Status::StreamEnd {
            break;
        }
        // No progress with room left means the stream ends early.
        if (inflater.total_in(), out.len()) == before && out.len() < out.capacity() {
            return Ok(None);
        }
    }
    let consumed = inflater.total_in() as usize;
    Ok((out.len() == raw_len && consumed == stored.len()).then_some(out))
}

/// Returns the CRC-32 of PNG and zlib.
fn crc32(bytes: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(bytes);
    hasher.finalize()
}

/// A little-endian cursor over a payload. Every read past its end is
/// [`OctoError::Malformed`].
pub(super) struct Fields<'a> {
    tag: Tag,
    bytes: &'a [u8],
    /// Bytes that strings may still hold.
    strings: usize,
}

impl<'a> Fields<'a> {
    pub(super) fn new(tag: Tag, bytes: &'a [u8]) -> Self {
        Self {
            tag,
            bytes,
            strings: 0,
        }
    }

    /// Limits the strings read from here on to `left` bytes together.
    pub(super) fn with_strings(mut self, left: usize) -> Self {
        self.strings = left;
        self
    }

    /// Returns how many bytes strings may still hold.
    pub(super) fn strings(&self) -> usize {
        self.strings
    }

    pub(super) fn error(&self, reason: &'static str) -> OctoError {
        OctoError::Malformed {
            chunk: self.tag,
            reason,
        }
    }

    pub(super) fn tag(&self) -> Tag {
        self.tag
    }

    pub(super) fn remaining(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn take(&mut self, len: usize) -> Result<&'a [u8], OctoError> {
        if len > self.bytes.len() {
            return Err(self.error(ENDS_EARLY));
        }
        let (head, rest) = self.bytes.split_at(len);
        self.bytes = rest;
        Ok(head)
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N], OctoError> {
        let bytes = self.take(N)?;
        <[u8; N]>::try_from(bytes).map_err(|_| self.error(ENDS_EARLY))
    }

    pub(super) fn u8(&mut self) -> Result<u8, OctoError> {
        self.array().map(u8::from_le_bytes)
    }

    pub(super) fn u16(&mut self) -> Result<u16, OctoError> {
        self.array().map(u16::from_le_bytes)
    }

    pub(super) fn i16(&mut self) -> Result<i16, OctoError> {
        self.array().map(i16::from_le_bytes)
    }

    pub(super) fn u32(&mut self) -> Result<u32, OctoError> {
        self.array().map(u32::from_le_bytes)
    }

    pub(super) fn u64(&mut self) -> Result<u64, OctoError> {
        self.array().map(u64::from_le_bytes)
    }

    pub(super) fn i32(&mut self) -> Result<i32, OctoError> {
        self.array().map(i32::from_le_bytes)
    }

    pub(super) fn bool(&mut self) -> Result<bool, OctoError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(self.error("a bool is neither 0 nor 1")),
        }
    }

    pub(super) fn rgba(&mut self) -> Result<Rgba8, OctoError> {
        let [r, g, b, a] = self.array()?;
        Ok(Rgba8::new(r, g, b, a))
    }

    /// Reads a name or key: a `str` of at most 64 KiB.
    pub(super) fn name(&mut self) -> Result<String, OctoError> {
        self.str(MAX_NAME, Limit::Name)
    }

    /// Reads a text: a `str` of at most 1 MiB.
    pub(super) fn text(&mut self) -> Result<String, OctoError> {
        self.str(MAX_TEXT, Limit::Text)
    }

    /// Reads a `str` of at most `max` bytes, and counts it before it is copied.
    fn str(&mut self, max: usize, limit: Limit) -> Result<String, OctoError> {
        let len = self.u32()? as usize;
        if len > max {
            return Err(OctoError::Limit(limit));
        }
        let bytes = self.take(len)?;
        self.strings = self
            .strings
            .checked_sub(len)
            .ok_or(OctoError::Limit(Limit::Strings))?;
        // The caller puts the string into a map or list, which this makes room for too.
        room(&[(len, 2)])?;
        let text =
            std::str::from_utf8(bytes).map_err(|_| self.error("a string is not valid UTF-8"))?;
        Ok(text.to_owned())
    }

    /// Reads a `u32` count of entries and checks it against `max` and against the bytes
    /// left, with every entry at least `min_size` bytes, before anything is allocated.
    pub(super) fn count(
        &mut self,
        min_size: usize,
        max: usize,
        limit: Limit,
    ) -> Result<usize, OctoError> {
        let count = self.u32()? as usize;
        self.check_count(count, min_size, max, limit)
    }

    /// Checks a count read in another width, as [`count`](Self::count) does.
    pub(super) fn check_count(
        &self,
        count: usize,
        min_size: usize,
        max: usize,
        limit: Limit,
    ) -> Result<usize, OctoError> {
        if count > max {
            return Err(OctoError::Limit(limit));
        }
        if count.saturating_mul(min_size) > self.remaining() {
            return Err(self.error("a count is larger than the payload"));
        }
        Ok(count)
    }
}

/// A payload being written, little-endian.
#[derive(Debug, Clone, Default)]
pub(super) struct Out {
    pub(super) bytes: Vec<u8>,
}

impl Out {
    /// Makes room for `len` more bytes and for 64 bytes of fixed fields after them, which the
    /// methods for numbers do not check. Strings do this for themselves.
    pub(super) fn reserve(&mut self, len: usize) -> Result<(), OutOfMemory> {
        const FIXED: usize = 64;
        memory::reserve(&mut self.bytes, len.saturating_add(FIXED))
    }

    pub(super) fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub(super) fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn i16(&mut self, value: i16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    pub(super) fn rgba(&mut self, color: Rgba8) {
        self.bytes
            .extend_from_slice(&[color.r, color.g, color.b, color.a]);
    }

    /// Writes a name or key: a `str` of at most 64 KiB.
    pub(super) fn name(&mut self, text: &str) -> Result<(), OctoError> {
        self.str(text, MAX_NAME, Limit::Name)
    }

    /// Writes a text: a `str` of at most 1 MiB.
    pub(super) fn text(&mut self, text: &str) -> Result<(), OctoError> {
        self.str(text, MAX_TEXT, Limit::Text)
    }

    /// Writes a `str` of at most `max` bytes.
    fn str(&mut self, text: &str, max: usize, limit: Limit) -> Result<(), OctoError> {
        if text.len() > max {
            return Err(OctoError::Limit(limit));
        }
        self.reserve(text.len() + 4)?;
        self.count(text.len())?;
        self.bytes.extend_from_slice(text.as_bytes());
        Ok(())
    }

    /// Writes what `f` writes with its `u32` length in front.
    pub(super) fn framed(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<(), OctoError>,
    ) -> Result<(), OctoError> {
        let at = self.bytes.len();
        self.u32(0);
        let start = self.bytes.len();
        f(self)?;
        let len = u32::try_from(self.bytes.len() - start);
        let len = len.map_err(|_| OctoError::Limit(Limit::Length))?;
        if let Some(slot) = self.bytes.get_mut(at..start) {
            slot.copy_from_slice(&len.to_le_bytes());
        }
        Ok(())
    }

    /// Writes a `u32` count or length.
    pub(super) fn count(&mut self, count: usize) -> Result<(), OctoError> {
        self.u32(u32::try_from(count).map_err(|_| OctoError::Limit(Limit::Length))?);
        Ok(())
    }
}

/// A chunk ready to be written, or kept as a file stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OutChunk {
    pub(super) tag: Tag,
    codec: u8,
    raw_len: u32,
    stored: Vec<u8>,
}

impl OutChunk {
    /// Returns a chunk with its payload stored as it is, codec 0.
    pub(super) fn stored(tag: Tag, payload: Vec<u8>) -> Result<Self, OctoError> {
        Ok(Self {
            tag,
            codec: CODEC_STORED,
            raw_len: raw_len(payload.len())?,
            stored: payload,
        })
    }

    /// Returns a chunk whose payload is `parts` one after the other, deflated, codec 1.
    pub(super) fn deflated(
        tag: Tag,
        parts: &[&[u8]],
        deflater: &mut Deflater,
    ) -> Result<Self, OctoError> {
        let raw_len = raw_len(parts_len(parts)?)?;
        let stored = deflater.deflate(parts).ok_or(OutOfMemory)?;
        Ok(Self {
            tag,
            codec: CODEC_ZLIB,
            raw_len,
            stored,
        })
    }

    /// Returns the chunk to read it.
    pub(super) fn as_chunk(&self) -> Chunk<'_> {
        Chunk {
            tag: self.tag,
            codec: self.codec,
            raw_len: self.raw_len,
            stored: &self.stored,
        }
    }

    /// Returns the bytes of the whole chunk in the file.
    pub(super) fn size(&self) -> usize {
        self.stored.len() + CHUNK_OVERHEAD
    }

    /// Appends the chunk to a file.
    pub(super) fn append_to(&self, out: &mut Vec<u8>) -> Result<(), OctoError> {
        append(out, self.tag, self.codec, self.raw_len, &[&self.stored])
    }
}

/// Appends a chunk whose payload is `parts` one after the other, without compression.
pub(super) fn append_stored(out: &mut Vec<u8>, tag: Tag, parts: &[&[u8]]) -> Result<(), OctoError> {
    let len = parts_len(parts)?;
    memory::reserve(out, len.saturating_add(CHUNK_OVERHEAD))?;
    append(out, tag, CODEC_STORED, raw_len(len)?, parts)
}

fn append(
    out: &mut Vec<u8>,
    tag: Tag,
    codec: u8,
    raw_len: u32,
    parts: &[&[u8]],
) -> Result<(), OctoError> {
    let length = u32::try_from(parts_len(parts)?).map_err(|_| OctoError::Limit(Limit::Length))?;
    out.extend_from_slice(&length.to_le_bytes());
    let start = out.len();
    out.extend_from_slice(&tag);
    out.extend_from_slice(&[codec, 0, 0, 0]);
    out.extend_from_slice(&raw_len.to_le_bytes());
    for part in parts {
        out.extend_from_slice(part);
    }
    let crc = crc32(out.get(start..).unwrap_or_default());
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(())
}

/// Returns the length of a payload given in parts, checked against the cap of a chunk.
pub(super) fn parts_len(parts: &[&[u8]]) -> Result<usize, OctoError> {
    parts
        .iter()
        .try_fold(0usize, |sum, part| sum.checked_add(part.len()))
        .ok_or(OctoError::Limit(Limit::ChunkLength))
}

/// A zlib compressor at the level of codec 1, reused across chunks, so a file with many
/// tiles sets up its tables once.
pub(super) struct Deflater {
    compress: Compress,
}

impl Deflater {
    pub(super) fn new() -> Result<Self, OutOfMemory> {
        room(&[(1, DEFLATER)])?;
        Ok(Self {
            compress: Compress::new(Compression::new(LEVEL), true),
        })
    }

    /// Deflates `parts` one after the other as one zlib stream. Returns `None` if memory
    /// runs out. The output is the same as one `ZlibEncoder` gives for the joined bytes.
    fn deflate(&mut self, parts: &[&[u8]]) -> Option<Vec<u8>> {
        // A reset allocates a 64 KiB buffer of the compressor again.
        room(&[(1, 64 << 10)]).ok()?;
        self.compress.reset();
        let len: usize = parts.iter().map(|part| part.len()).sum();
        let mut out = Vec::new();
        out.try_reserve_exact(len / 2 + 64).ok()?;
        for part in parts {
            let mut input = *part;
            while !input.is_empty() {
                input = self.step(input, &mut out, FlushCompress::None)?;
            }
        }
        loop {
            let before = self.compress.total_out();
            reserve(&mut out)?;
            let status = self
                .compress
                .compress_vec(&[], &mut out, FlushCompress::Finish)
                .ok()?;
            if status == Status::StreamEnd {
                return Some(out);
            }
            if self.compress.total_out() == before && out.len() < out.capacity() {
                return None;
            }
        }
    }

    /// Compresses some of `input` into `out` and returns the rest.
    fn step<'a>(
        &mut self,
        input: &'a [u8],
        out: &mut Vec<u8>,
        flush: FlushCompress,
    ) -> Option<&'a [u8]> {
        reserve(out)?;
        let before = (self.compress.total_in(), out.len());
        self.compress.compress_vec(input, out, flush).ok()?;
        let consumed = usize::try_from(self.compress.total_in() - before.0).ok()?;
        // No progress with room left would loop forever; zlib always makes progress then.
        if consumed == 0 && out.len() == before.1 {
            return None;
        }
        input.get(consumed..)
    }
}

/// Makes room in `out` for more output, doubling it when full.
fn reserve(out: &mut Vec<u8>) -> Option<()> {
    if out.len() == out.capacity() {
        out.try_reserve(out.capacity().max(64)).ok()?;
    }
    Some(())
}

/// Checks a raw length against the cap of a chunk.
pub(super) fn raw_len(len: usize) -> Result<u32, OctoError> {
    if len > MAX_RAW {
        return Err(OctoError::Limit(Limit::ChunkLength));
    }
    u32::try_from(len).map_err(|_| OctoError::Limit(Limit::Length))
}

/// Returns the header of a file this library writes: minor version 0, draft.
pub(super) fn header() -> [u8; HEADER_LEN] {
    let mut out = [0; HEADER_LEN];
    let fields = SIGNATURE
        .iter()
        .copied()
        .chain([MAJOR])
        .chain(MINOR.to_le_bytes())
        .chain(FLAG_DRAFT.to_le_bytes());
    for (slot, byte) in out.iter_mut().zip(fields) {
        *slot = byte;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_png() {
        // The CRC of the PNG `IEND` chunk, which has no data.
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn inflate_needs_the_exact_raw_length() {
        let chunk =
            OutChunk::deflated(*b"IMAG", &[&[7; 1000]], &mut Deflater::new().unwrap()).unwrap();
        assert_eq!(inflate(&chunk.stored, 1000), Ok(Some(vec![7; 1000])));
        assert_eq!(inflate(&chunk.stored, 999), Ok(None));
        assert_eq!(inflate(&chunk.stored, 1001), Ok(None));
        assert_eq!(inflate(&chunk.stored, 0), Ok(None));
        let short = &chunk.stored[..chunk.stored.len() - 1];
        assert_eq!(inflate(short, 1000), Ok(None));
        let mut long = chunk.stored.clone();
        long.push(0);
        assert_eq!(inflate(&long, 1000), Ok(None));
        assert_eq!(inflate(&[], 0), Ok(None));
    }

    #[test]
    fn inflate_stops_a_bomb_at_its_raw_length() {
        let chunk = OutChunk::deflated(
            *b"IMAG",
            &[&vec![0; 1 << 20]],
            &mut Deflater::new().unwrap(),
        )
        .unwrap();
        assert!(chunk.stored.len() < 2048);
        assert_eq!(inflate(&chunk.stored, 100), Ok(None));
    }

    #[test]
    fn a_reused_deflater_matches_one_encoder_per_payload() {
        use std::io::Write as _;
        let one = |bytes: &[u8]| {
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), Compression::new(LEVEL));
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        let noise: Vec<u8> = (0..200_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut deflater = Deflater::new().unwrap();
        for parts in [
            &[][..],
            &[&b"head"[..], &noise],
            &[&noise[..1000], &noise[1000..], &[]],
        ] {
            let joined = parts.concat();
            assert_eq!(deflater.deflate(parts), Some(one(&joined)));
        }
    }

    #[test]
    fn inflates_an_empty_payload() {
        let chunk = OutChunk::deflated(*b"IMAG", &[], &mut Deflater::new().unwrap()).unwrap();
        assert_eq!(inflate(&chunk.stored, 0), Ok(Some(Vec::new())));
    }

    #[test]
    fn header_has_the_signature_version_and_draft_flag() {
        assert_eq!(
            header(),
            [
                0x89, b'O', b'C', b'T', b'O', b'\r', b'\n', 0x1a, b'\n', 2, 0, 0, 1, 0, 0, 0
            ]
        );
    }

    #[test]
    fn rejects_other_major_versions_and_short_headers() {
        let mut bytes = header().to_vec();
        bytes[9] = 3;
        assert_eq!(
            Chunks::open(&bytes, MAX_CHUNKS).err(),
            Some(OctoError::UnsupportedVersion(3))
        );
        assert_eq!(
            Chunks::open(&header()[..10], MAX_CHUNKS).err(),
            Some(OctoError::Truncated)
        );
        assert_eq!(
            Chunks::open(b"\x89PNG", MAX_CHUNKS).err(),
            Some(OctoError::NotOcto)
        );
    }
}
