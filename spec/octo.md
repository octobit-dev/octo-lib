# The `.octo` file format, version 2

Status: accepted design, 2026-12-23. Byte layouts can change until 2.0 is frozen at M3.

This is version 2 of `.octo`, the file format of octo-lib and of programs built on it such as OctoBit Studio. It replaces the legacy TypeScript Studio format (version 1), which octo-lib still reads and writes (section 9). A second implementation should be possible from this document alone. Files use the extension `.octo` and the MIME type `application/vnd.octobit.octo`.

"Must" is a requirement and "should" a recommendation. A reader that breaks a "must" does not conform.

## Contents

1. Goals and non-goals
2. Comparison with other formats
3. Container
4. Data model and chunks
5. Compositing and blend modes
6. History
7. Determinism and canonical writing
8. Limits and hostile input
9. Legacy files (version 1)
10. Decisions
11. Implementation plan
12. Sources

## 1. Goals and non-goals

### Goals

A file can carry a log of how the image was made, enough to replay a timelapse and to serve as evidence of hand-made work. The log is hash-chained, and a user who wants to can sign each session with their own key.

Pixels are palette indices by default. A palette has named colors and ramps, and changing it recolors every indexed pixel. Layers that need free colors are RGBA.

Anything in an `.aseprite` file converts without loss: frames with durations, tags with direction and repeat, cels with their own position and size, linked cels, tilemaps and tilesets, slices with 9-slice and pivot, user data on every object, color modes. From PSD come blend modes, layer masks and non-destructive adjustment layers such as a palette swap.

Beyond that:

- Every conforming reader composites a file to the same bits, native and `wasm32`.
- One engine version writes the same bytes for the same document on every target. No timestamps, random ids or hidden state.
- A reader can load the structure of a large animation first and the pixels of a frame only when it shows it. For a large image it loads only the tiles in view.
- Old readers open newer files of the same major version and skip what is safe to skip.
- A reader never allocates past fixed caps, whatever the file claims, so bad input cannot make the library panic.
- Only permissive, pure-Rust dependencies that build for `wasm32`: `flate2` for deflate and `crc32fast` for CRC-32, both already pulled in by `png`; `sha2` (MIT OR Apache-2.0) for SHA-256; and `ed25519-dalek` (BSD-3-Clause) for signatures, behind a `sign` feature.

### Non-goals

- Proof that a person drew the image. History is evidence, not proof (6.7), and a signature only says which key saved the file. The format does not claim to detect AI-generated images.
- Vector layers, text layers, smart objects. They are not pixel data and would need a renderer that matches across targets. A later major version can add them.
- More than 8 bits per channel, CMYK, Lab. Pixel art and the engine use 8-bit sRGB (PSD goes to 32 bits).
- Reading `.aseprite` or `.psd` data inside `.octo`. Importers convert into this model, and `.aseprite` import uses an existing crate, as `docs.md` requires.
- How the engine keeps pixels in memory, open decision 3 in `docs.md`. The file stores large images as tiles either way (3.8).
- Generating or storing keys. The program that signs passes the key in (6.6).
- A ZIP container (10.8). One chunk stream is easier to read lazily and to write deterministically.

## 2. Comparison with other formats

"No" means the format has no equivalent.

| Feature | `.octo` v1 (legacy Studio) | `.aseprite` | `.psd` | OpenRaster | `.octo` v2 |
| --- | --- | --- | --- | --- | --- |
| Container | 14-byte header, gzip JSON, PNG per layer | header, frames of typed chunks | 5 sections with lengths | ZIP with `stack.xml` and PNG files | typed chunks with CRC, index |
| Byte order | big-endian | little-endian | big-endian | n/a (XML, PNG) | little-endian |
| Compression | gzip, PNG | zlib per cel | raw, PackBits, ZIP | deflate (ZIP, PNG) | zlib deflate per chunk, per tile for large images |
| Integrity check | none | none | none | ZIP CRC | CRC-32 per chunk, SHA-256 chain over history |
| Signatures | no | no | no | no | optional Ed25519 per history session |
| Color modes | RGBA | RGBA, grayscale, indexed | bitmap, gray, indexed, RGB, CMYK, Lab, and more | RGBA PNG | indexed and RGBA, per layer |
| Indexed layers | no | yes, whole sprite | no, indexed images have no layers | no | yes, default |
| Palette | swatch list | entries with names | 768-byte color table | no | named colors, ramps, several palettes |
| Groups | yes | yes | yes (section dividers) | yes (stacks) | yes |
| Blend modes | normal | 19 | 27 plus pass-through | 15 plus 5 Porter-Duff operators | 11 in 2.0, the rest reserved |
| Layer masks | no | no (mask chunk deprecated) | raster and vector | no | raster |
| Clipping | children of a pixel layer | no | clipping flag | no | children of a pixel layer |
| Adjustment layers | no | no | 20 kinds | no | palette swap and remap in 2.0 |
| Frames and durations | no | yes, ms per frame | timeline, partly documented | no | yes, ms per frame |
| Tags | no | direction and repeat | no | no | direction and repeat |
| Cel position and size | full canvas | yes | layer rectangle | layer x, y | yes |
| Linked cels | no | yes | no | no | yes |
| Tilemaps and tilesets | no | yes | no | no | yes |
| Slices | no | 9-slice, pivot, per-frame keys | slices resource | no | 9-slice, pivot, per-frame keys |
| User data | no | text, color, typed properties | XMP metadata | extensions | text, color, typed properties |
| History | no | no | optional text log in metadata | no | edit log with keyframes and a hash chain |
| Random access | no | frame lengths allow skipping | section lengths allow skipping | ZIP central directory | index chunk, 256 x 256 tiles |
| Largest canvas | no limit set | 65535 x 65535 | 30000 (PSB 300000) per side | no limit set | 64 Mi pixels in 2.0 |
| Specification | code only | public document | public document | public document | this document |

## 3. Container

### 3.1 Data types

All integers are little-endian, like WebAssembly, x86 and ARM, so tilemaps and other `u32` arrays can be exposed as views without byte swapping. Version 1 was big-endian.

| Type | Size | Meaning |
| --- | --- | --- |
| `u8`, `u16`, `u32`, `u64` | 1, 2, 4, 8 | unsigned integers |
| `i16`, `i32`, `i64` | 2, 4, 8 | two's complement integers |
| `f64` | 8 | IEEE 754 binary64, kept as stored bits; only in user data (4.10) |
| `bool` | 1 | `0` or `1`; any other value is an error |
| `id` | 4 | `u32` object id (section 3.6); `0` means none or the document |
| `str` | 4 + n | `u32` byte length, then UTF-8 without a terminator. Invalid UTF-8 is an error. Writers do not normalize strings |
| `rgba` | 4 | red, green, blue, alpha bytes; straight (not premultiplied) alpha; sRGB |
| `rect` | 16 | `x: i32`, `y: i32`, `width: u32`, `height: u32` |
| `tag4` | 4 | four ASCII letters `A-Z` or `a-z` |

No padding. Reserved fields and bits are written as zero; readers ignore reserved bits and reject a nonzero reserved byte only where this document says so.

### 3.2 File layout

```
header          16 bytes
chunk           HEAD, first
chunk           iNDX, optional, second if present
chunk ...
chunk           OEND, last
```

Nothing may follow `OEND`. A file that ends before it is truncated and must be reported as such.

### 3.3 Header

| Offset | Type | Field | Value |
| --- | --- | --- | --- |
| 0 | 9 bytes | signature | `89 4F 43 54 4F 0D 0A 1A 0A` (`\x89OCTO\r\n\x1a\n`) |
| 9 | `u8` | major version | `2` |
| 10 | `u16` | minor version | `0` for this document |
| 12 | `u32` | flags | bit 0: draft (section 11); other bits reserved |

The signature works like PNG's: the high bit of byte 0 breaks on 7-bit transfers, `\r\n` and the final `\n` catch line-ending conversion, and `\x1a` stops a DOS `type`. Version 1 files start with `OCTO` (`4F 43 54 4F`), so byte 0 tells the versions apart.

### 3.4 Chunks

| Offset | Type | Field | Meaning |
| --- | --- | --- | --- |
| 0 | `u32` | length | bytes of the stored payload, after compression |
| 4 | `tag4` | type | chunk type |
| 8 | `u8` | codec | 0 stored, 1 zlib deflate; others reserved |
| 9 | 3 bytes | reserved | zero |
| 12 | `u32` | raw length | bytes of the payload after decompression; equal to length when codec is 0 |
| 16 | length bytes | payload | |
| 16 + length | `u32` | CRC | CRC-32 over bytes 4 to 16 + length: type, codec, reserved, raw length, stored payload |

The CRC is the PNG and zlib one (ISO 3309, polynomial `0x04C11DB7`, register starts at all ones, result inverted), stored little-endian and checked before decompression.

Codec 1 is a zlib stream (RFC 1950, deflate RFC 1951). Not gzip, whose header has a modification time. Decompress with an output limit of raw length; any other output size is an error.

Codec 2 is reserved for zstd and is not in 2.0. It beats deflate on speed and ratio, but the `zstd` crate (MIT) wraps libzstd (BSD-3-Clause OR GPL-2.0), which needs a C compiler for `wasm32`, and pure-Rust `ruzstd` (MIT) has a mature decoder but a young encoder. A minor version can add it once a permissive pure-Rust encoder exists.

A later minor version may append fields to a chunk, so readers ignore trailing bytes they do not know. Writers write exactly the fields of the header's version.

### 3.5 Chunk types and unknown chunks

As in PNG, the case of each letter of the type means something:

| Letter | Uppercase | Lowercase |
| --- | --- | --- |
| 1st | critical: needed to show the image | ancillary: a reader may skip it |
| 2nd | public: defined in this document | private: defined by one program |
| 3rd | must be uppercase in 2.x | reserved |
| 4th | unsafe to copy: an editor that changed critical data must drop it unless it understands it | safe to copy: an editor may keep it unchanged |

- An unknown critical chunk is an unsupported feature. The reader stops and reports its type; it must not guess.
- Unknown ancillary chunks are skipped. An editor that saves the file keeps those with a lowercase 4th letter. It keeps those with an uppercase 4th letter only if it changed no critical chunk, and drops them otherwise.
- Private chunks (lowercase 2nd letter) hold one program's own data, such as a Studio panel layout, and must be ancillary.

Chunks of 2.0:

| Type | Kind | Count | Content | Section |
| --- | --- | --- | --- | --- |
| `HEAD` | critical | 1 | canvas, color mode, active palette, next id | 4.1 |
| `iNDX` | ancillary | 0-1 | offsets of chunks for random access | 3.7 |
| `PALT` | critical | 1+ | one palette | 4.2 |
| `FRAM` | critical | 1 | frame count and durations | 4.3 |
| `LAYR` | critical | 0+ | one layer | 4.4 |
| `TSET` | critical | 0+ | one tileset | 4.7 |
| `CELL` | critical | 0+ | one cel | 4.5 |
| `IMAG` | critical | 0+ | one pixel grid, or the header of a tiled one | 4.6 |
| `ITIL` | critical | 0+ | one tile of a large image | 3.8 |
| `tAGS` | ancillary | 0-1 | animation tags | 4.8 |
| `sLCE` | ancillary | 0+ | one slice | 4.9 |
| `uSER` | ancillary | 0-1 | user data of all objects | 4.10 |
| `mETa` | ancillary | 0-1 | title, author, license, software | 4.11 |
| `cPRF` | ancillary | 0-1 | color profile | 4.11 |
| `vIEW` | ancillary | 0-1 | editor state: active layer, zoom, colors | 4.11 |
| `pRVW` | ancillary | 0-1 | small preview image | 4.11 |
| `hKEY` | ancillary | 0+ | history keyframe | 6.3 |
| `hIST` | ancillary | 0+ | history log segment | 6.2 |
| `hSIG` | ancillary | 0+ | signature of one history session | 6.6 |
| `OEND` | critical | 1 | end of file, empty payload | 3.2 |

Tags, slices and user data are ancillary because frames composite correctly without them. They are unsafe to copy because they point at frames and object ids, which an editor that does not know them could break by editing.

### 3.6 Object ids

Palettes, layers, cels, images, tilesets, tags and slices share one `u32` id space per file. `0` is the document, or "none" in a reference. `HEAD.next_id` is above every id in the file. Ids are never reused within a document, even across undo and redo, as with `LayerId` in the engine. Duplicate ids and references to ids that are missing or of the wrong kind are errors.

Frames have no ids; they are indexed from 0. Ids are not random, so the bytes stay stable.

### 3.7 Index (`iNDX`)

The index lets a reader load the structure first and fetch pixels later, for example only the visible frames, or over HTTP range requests.

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | count | number of entries |
| per entry: `tag4` | type | chunk type |
| `id` | object | id of the object the chunk holds, `0` for chunks without one |
| `u32` | frame | first frame that uses the chunk, `0xFFFFFFFF` for none |
| `u32` | tile | for `ITIL`, the tile number `row x columns + column`; `0xFFFFFFFF` otherwise |
| `u64` | offset | byte offset of the chunk from the start of the file |
| `u32` | size | bytes of the whole chunk, header and CRC included |

It lists every chunk after itself, in file order, except `OEND`. Offsets are `u64` so later versions can pass 4 GiB. Sitting right after `HEAD`, the index comes back with a range request for the first few KiB. The writer can put it there because it compresses all chunks before writing anything.

Readers do not trust it: before using an entry they check that the chunk at the offset has the listed type, a valid CRC and the listed object. A reader that does not load lazily can ignore `iNDX` and read chunks in order.

### 3.8 Tiled storage

An image of at most 256 x 256 is stored in one piece, its pixels inside its `IMAG` chunk. Small sprites pay nothing for tiles.

A larger image is cut into a grid of 256 x 256 tiles, one `ITIL` chunk each. `IMAG` then holds only the header (storage 1, 4.6), and the tiles follow it. With 300 x 200 pixels the grid is 2 x 1 tiles: 256 x 200 and 44 x 200. Edge tiles are clipped to the image, never padded.

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | image | the `IMAG` this tile belongs to |
| `u32` | column | tile column, from 0 at the left |
| `u32` | row | tile row, from 0 at the top |
| tile width x tile height x bytes per pixel | pixels | row by row from the top, in the image's format |

Tile width is `min(256, image width - 256 x column)`, tile height likewise. Raw length must be exactly 12 plus the pixel bytes.

A tile whose pixels are all transparent is not written. A missing tile reads as all transparent: the transparent index for indexed images, `(0, 0, 0, 0)` for RGBA, tile reference 0 for tilemaps, 0 for masks. With transparent index `0xFFFF`, indexed images have no transparent pixels, so every tile is written.

The `ITIL` chunks of an image come right after its `IMAG`, in row-major order, each tile at most once and inside the grid. Anything else is an error. `iNDX` lists each tile with its number, so a reader can fetch only the tiles on screen.

The tile size is a field of `IMAG`, but 2.0 writers and readers use only 256, which keeps writing canonical. A reader reports any other value as unsupported.

The cost: each tile compresses on its own, so a large image takes about 1-3% more bytes than one deflate stream would. In return a reader never decompresses more than 256 KiB to show one part of an image, and a writer can skip empty areas of a big canvas.

### 3.9 Versioning and compatibility

- The major version changes when a 2.x reader could misread the file. Readers reject a major version they do not know.
- A minor version adds chunk types, fields at the end of a chunk, enum values or flag bits. A 2.0 reader opens a 2.5 file, skips unknown ancillary chunks and trailing fields, and reports unknown critical chunks and unknown values in critical fields as unsupported.
- Writers set the lowest minor version that covers what they write, so a file with only 2.0 features says 2.0 and older readers open it.
- New readers read every older minor version of their major version.
- An unknown enum value in a critical field (layer kind, blend mode, pixel format, adjustment kind, codec, storage) is an unsupported feature. A lenient mode may hide the affected layer and list what it hid, but must never composite it as something else.

## 4. Data model and chunks

A document is a fixed-size canvas, a list of frames, a tree of layers and one or more palettes. A layer has at most one cel per frame; a cel places an image on the canvas. Images are pixel grids that cels, tilesets and masks refer to by id.

Every list of layers (the root and the children of any layer) runs bottom to top as in the engine, so index 0 is drawn first. Studio lists top to bottom; see section 9.

`x` grows right, `y` grows down, `(0, 0)` is the top left canvas pixel. Pixel grids are stored row by row from the top.

### 4.1 Document (`HEAD`)

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | width | canvas width in pixels, at least 1 |
| `u32` | height | canvas height in pixels, at least 1 |
| `u8` | color mode | 0 indexed, 1 RGBA: default format for new layers and for export; existing layers keep theirs |
| `u8` | reserved | zero |
| `u16` | transparent index | index that indexed pixels use for "no pixel", 0-255, or `0xFFFF` for none; any other value is an error (section 4.6) |
| `id` | active palette | the palette indexed pixels use; must name a `PALT` |
| `u8` | pixel width | pixel aspect ratio, width part; 1 for square pixels |
| `u8` | pixel height | pixel aspect ratio, height part; 1 for square pixels |
| `i16` | grid x | grid origin |
| `i16` | grid y | |
| `u16` | grid width | 0 for no grid |
| `u16` | grid height | 0 for no grid |
| `id` | next id | greater than every id in the file |
| `str` | name | document name, may be empty |

There is no grayscale mode. Aseprite grayscale imports as RGBA, or as indexed with a gray palette when every pixel is opaque or fully transparent.

### 4.2 Palette (`PALT`)

A file has at least one palette. Indexed pixels show `HEAD.active palette`; the others are alternates, such as skins or day and night variants. Since indexed pixels store only positions, switching the active palette recolors every indexed layer, tileset and preview at once.

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | id | palette id |
| `str` | name | for example `Document`, `Night` |
| `u16` | count | number of colors, 1 to 256 |
| count x entry | colors | see below |
| `u16` | ramp count | number of ramps |
| ramp count x ramp | ramps | see below |

Entry:

| Type | Field | Meaning |
| --- | --- | --- |
| `rgba` | color | straight-alpha sRGB; alpha below 255 is allowed |
| `u8` | flags | bit 0: has a name; bit 1: locked against edits in an editor |
| `str` | name | present only if bit 0 is set, for example `skin shadow` |

A ramp lists indices from dark to light, for shading and gradient maps.

| Type | Field | Meaning |
| --- | --- | --- |
| `str` | name | for example `skin` |
| `u16` | length | 1 to 256 |
| length x `u8` | indices | positions in this palette; each must be below count |

A palette holds at most 256 colors because indexed pixels are `u8` (`MAX_COLORS` in `palette.rs`; see 10.9). An indexed pixel at or above the active palette's count is an error unless it equals the transparent index. Readers check this when decoding an image and when the active palette changes.

RGBA layers ignore the palette. An editor may offer "snap RGBA layers to palette" as an explicit operation, but the format never does it implicitly.

### 4.3 Frames (`FRAM`)

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | count | number of frames, at least 1 |
| count x `u32` | durations | milliseconds per frame, 1 to 65535 |

The engine creates 100 ms frames. The 65535 ms cap is Aseprite's `WORD` duration, so files convert both ways.

### 4.4 Layers (`LAYR`)

`LAYR` chunks come in tree order, a layer before its children and siblings bottom to top. Parents always come first, so there can be no cycles.

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | id | layer id |
| `id` | parent | parent layer, `0` at the root |
| `u8` | kind | 0 pixel, 1 group, 2 tilemap, 3 adjustment, 4 reference |
| `u8` | format | pixel format of its cels: 0 indexed, 1 RGBA for kinds 0 and 4; 2 tilemap for kind 2; 0 for groups and adjustments |
| `u16` | flags | see below |
| `u8` | opacity | 0 transparent to 255 opaque |
| `u8` | blend mode | section 5; 0 normal |
| `u16` | reserved | zero |
| `id` | tileset | the tileset of a tilemap layer, `0` otherwise |
| `id` | mask | image of the layer mask, format 3, `0` for no mask (section 4.6) |
| `i32` | mask x | canvas position of the mask image |
| `i32` | mask y | |
| `u8` | mask default | mask value outside the mask image, 0 or 255 |
| `u8` | mask flags | bit 0: disabled, the mask is kept but not applied |
| `str` | name | layer name |
| `u16` | adjustment kind | only for kind 3, section 4.4.2 |
| bytes | adjustment params | only for kind 3: `u32` length, then the parameters |

Flags:

| Bit | Meaning |
| --- | --- |
| 0 | visible |
| 1 | locked against pixel changes |
| 2 | collapsed in the layer panel; compositing ignores it |
| 3 | locked against moves |
| 4 | background: opaque, at the bottom, cannot move (Aseprite) |
| 5 | prefer linked cels when new frames are added (Aseprite) |

#### 4.4.1 Layer kinds

- Pixel (0): at most one cel per frame, indexed or RGBA. Its children, if any, are clipped to its pixels: they draw onto the base pixels with their own blend modes, their alpha multiplied by the base pixel's alpha (5.4). A PSD clipping group imports as this structure.
- Group (1): children, no cels.
- Tilemap (2): at most one cel per frame, whose image has format 2 (tile references into the layer's tileset). It is rendered to pixels (4.7), then composited like a pixel layer.
- Adjustment (3): no cels, no children. It changes the backdrop below it inside its parent (section 5.4, step 6).
- Reference (4): cels like a pixel layer, usually RGBA, shown by an editor as a tracing aid. Never composited, exported or linted. Aseprite reference layers (layer flag 64) map here.

#### 4.4.2 Adjustment kinds

Adjustments in 2.0 keep the image inside a palette and never invent colors.

| Kind | Name | Parameters | Effect on one backdrop pixel `p` |
| --- | --- | --- | --- |
| 0 | palette swap | `id` target palette | if `p` equals color `i` of the active palette (exact RGBA, lowest `i` wins) and the target has a color `i`, `p` becomes target color `i`; otherwise unchanged |
| 1 | index remap | `u16` n, then n pairs `u8 from, u8 to` | if `p` equals active color `from` (exact RGBA, lowest index wins) of a pair, `p` becomes active color `to`; pairs are sorted by `from`, no duplicates |

Reserved for later minor versions, each needing an exact integer definition before it ships:

| Kind | Name | Note |
| --- | --- | --- |
| 2 | quantize to palette | `map_to_palette` from `octobit-pixel`: nearest color in OKLab, lower index on a tie |
| 3 | gradient map to ramp | luminance picks a position in a ramp |
| 4 | invert | `255 - c` per channel, may leave the palette |
| 5 | threshold | two palette colors |
| 6 | posterize | |
| 7 | brightness and contrast, hue and saturation, levels, curves | need integer definitions that match across targets |

Pixels with alpha 0 are never adjusted. Matching is on exact RGBA, so a pixel blended from two layers at partial opacity matches no palette color and stays as it is: adjustments work on palette colors, not on mixtures.

### 4.5 Cels (`CELL`)

A cel puts an image on the canvas for one layer in one frame. No cel, no pixels.

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | id | cel id, so user data can refer to it |
| `id` | layer | a pixel, tilemap or reference layer |
| `u32` | frame | frame index |
| `id` | image | the image this cel shows |
| `i32` | x | canvas position of the image's top left pixel; may be negative |
| `i32` | y | |
| `u8` | opacity | cel opacity, 255 by default (Aseprite cel opacity) |
| `u8` | reserved | zero |
| `i16` | z-index | render order offset, 0 by default (section 5.4) |

There is at most one cel per (layer, frame). The image format matches the layer: indexed or RGBA images for pixel and reference layers of that format, tilemap images for tilemap layers.

Linked cels share one image, so editing one edits all. They may differ in position and opacity; an Aseprite import gives them the same.

An image may lie partly or fully off the canvas. Those pixels are kept but not composited, and moving the cel back brings them back.

### 4.6 Images (`IMAG`)

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | id | image id |
| `u8` | format | 0 indexed (1 byte per pixel), 1 RGBA (4 bytes), 2 tilemap (`u32` per tile), 3 mask (1 byte, 0 to 255); 4 reserved for indexed with `u16` indices (10.9) |
| `u8` | storage | 0 one payload, 1 tiles (3.8) |
| `u16` | tile size | 0 for storage 0, 256 for storage 1 |
| `u32` | width | pixels, or tiles for format 2; at least 1 |
| `u32` | height | |
| width x height x bytes per pixel | pixels | only for storage 0; row by row from the top |

Storage is 0 when width and height are both at most 256, and 1 otherwise. A reader rejects the other combinations. For format 2 the grid counts tile references, so a tilemap tiles only past 256 x 256 references.

With storage 0, raw length must be at least 16 plus the pixel bytes; check before allocating. Fields from later minor versions go after the pixels, or after `height` with storage 1.

Format 0, indexed: each byte is a position in the active palette, or the transparent index from `HEAD`. That index is transparent whatever color the palette has there, as Aseprite treats it outside the background layer. With `0xFFFF` every byte is a color.

Format 1, RGBA: straight-alpha sRGB, laid out like `RgbaBuffer`.

Format 2, tilemap: each `u32` is a tile reference, with Aseprite's bit masks:

| Bits | Mask | Meaning |
| --- | --- | --- |
| 0-28 | `0x1FFFFFFF` | tile index in the tileset; 0 is the empty tile |
| 29 | `0x20000000` | flip horizontally |
| 30 | `0x40000000` | flip vertically |
| 31 | `0x80000000` | flip diagonally (swap x and y), only for square tiles |

Format 3, mask: 0 hides, 255 shows, values in between scale alpha. Only layer masks use it.

An image that no cel, tileset or layer refers to must not be written.

### 4.7 Tilesets (`TSET`)

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | id | tileset id |
| `str` | name | |
| `u16` | tile width | 1 to 1024 |
| `u16` | tile height | 1 to 1024 |
| `u32` | tile count | including the empty tile 0 |
| `u8` | format | 0 indexed, 1 RGBA |
| `u8` | flags | bits 0-2: auto-match flipped tiles in x, y, diagonal (Aseprite flags 8, 16, 32); editor behavior only |
| `i16` | base index | number an editor shows for tile 1, 1 by default (Aseprite) |
| `id` | image | an image of the tileset format, tile width wide and tile height x tile count high: tile `i` is rows `i x tile height` to `(i + 1) x tile height - 1` |

Tile 0 is empty and must be fully transparent. If an Aseprite tileset lacks the "tile 0 is empty" flag, the importer inserts an empty tile and shifts indices by one.

Rendering a tilemap cel: each reference covers `tile width x tile height` canvas pixels from the cel position. For a canvas pixel at `(u, v)` inside its tile, find the source pixel by applying in order: diagonal bit, swap `u` and `v`; horizontal bit, `u = tile width - 1 - u`; vertical bit, `v = tile height - 1 - v`. A tile index at or above tile count is an error. This order still needs checking against Aseprite's renderer before 2.0 is frozen.

### 4.8 Tags (`tAGS`)

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | count | number of tags |
| per tag: `id` | id | tag id |
| `u32` | from | first frame, inclusive |
| `u32` | to | last frame, inclusive, at least `from` |
| `u8` | direction | 0 forward, 1 reverse, 2 ping-pong, 3 ping-pong reverse |
| `u8` | reserved | zero |
| `u16` | repeat | 0 not set (loop in an editor, once on export), n plays n times; ping-pong counts each direction as one play, as in Aseprite |
| `rgba` | color | color of the tag in the timeline |
| `str` | name | for example `walk` |

Tags may overlap and nest, as in Aseprite. Editors show them in list order.

### 4.9 Slices (`sLCE`)

A slice is a named rectangle that can change per frame, for 9-slice scaling, hit boxes and pivots.

| Type | Field | Meaning |
| --- | --- | --- |
| `id` | id | slice id |
| `str` | name | |
| `u8` | flags | bit 0: 9-slice center present; bit 1: pivot present |
| `u32` | key count | at least 1, sorted by frame, no duplicate frames |
| per key: `u32` | frame | the key applies from this frame until the next key |
| `rect` | bounds | canvas rectangle; width or height 0 hides the slice from this frame on |
| `rect` | center | only with flag bit 0; relative to the bounds |
| `i32`, `i32` | pivot | only with flag bit 1; relative to the bounds' origin |

### 4.10 User data (`uSER`)

User data can sit on the document (id 0), palettes, layers, cels, images, tilesets, tags, slices and single tiles.

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | count | number of entries, sorted by (target, sub), no duplicates |
| per entry: `id` | target | object id, `0` for the document |
| `u32` | sub | tile index for a tile of tileset `target`, `0xFFFFFFFF` otherwise |
| `u8` | flags | bit 0: text; bit 1: color; bit 2: properties |
| `str` | text | only with bit 0 |
| `rgba` | color | only with bit 1 |
| map | properties | only with bit 2 |

A map is a `u32` count, then entries of `str` key, `u8` type and value. Keys are unique and sorted by bytes.

| Type | Value |
| --- | --- |
| 1 | `bool` |
| 2 | `i64` (8 bytes) |
| 3 | `u64` |
| 4 | `f64`, IEEE 754 bits; stored, never computed on |
| 5 | `str` |
| 6 | bytes: `u32` length, then bytes |
| 7 | `rgba` |
| 8 | point: `i32` x, `i32` y |
| 9 | `rect` |
| 10 | list: `u32` count, then typed values (`u8` type and value each) |
| 11 | map, nested |
| 12 | UUID, 16 bytes |

Lists and maps nest at most 16 levels. Aseprite extension property maps (nonzero key) go into a nested map under the key `ext:<extension id>`.

### 4.11 Metadata and editor chunks

`mETa` (safe to copy) is a map as in 4.10. Suggested keys: `title`, `author`, `license` (an SPDX expression), `description`, `software`. Writers add nothing on their own: no dates, user names or machine names.

`cPRF`, color profile:

| Type | Field | Meaning |
| --- | --- | --- |
| `u8` | kind | 0 sRGB, 1 embedded ICC profile |
| bytes | ICC | only for kind 1: `u32` length and the profile |

Compositing always uses the stored sRGB bytes. Like Aseprite, we carry the profile for display and export only; it never changes pixel values in the engine.

`vIEW` (unsafe to copy) is editor state: active layer `id`, active frame `u32`, zoom `u16` in percent, primary and secondary color `rgba`, recent colors (`u16` count, then `rgba` each). The legacy `activeLayerIndex`, `scale`, `primaryColor`, `secondaryColor` and `colorHistory` land here.

`pRVW` is a preview for file managers and pickers, at most 256 x 256: `u16` width, `u16` height, RGBA bytes. It is frame 0, composited and scaled down by nearest neighbour with the smallest integer factor `k` that fits both sides into 256, taking the pixel at `(x k, y k)`. Written only when the caller asks.

## 5. Compositing and blend modes

The composite of a frame is defined to the bit; every conforming reader produces the same bytes. The engine's source-over in `composite.rs` is the reference for mode 0, and every other mode reduces to it when its blend function returns the source.

A pixel with alpha 0 has no color: every step below that ends with alpha 0 stores `(0, 0, 0, 0)`. Source-over (5.2) and the blend modes (5.3) cannot break it over a destination that follows it, since a source alpha above 0 gives a result alpha of at least 1. The group mix (5.4, step 5) and the adjustment mix (step 6) can end at alpha 0 and apply the rule there.

### 5.1 Integer helpers

Values are bytes 0 to 255, intermediates `u32`, and `/` is integer division rounding toward zero.

```
mul255(a, b) = (a * b + 127) / 255             rounds to nearest; 255 is odd, so no ties
div_round(n, d) = (2 * n + d) / (2 * d)        n / d rounded half up, d > 0
```

### 5.2 Source-over (the engine today)

Source pixel `s = (sr, sg, sb, sa)`, drawn with opacity `op` over destination `d = (dr, dg, db, da)`:

```
a  = mul255(sa, op)
if a == 0:                 d unchanged
if a == 255 or da == 0:    d = (sr, sg, sb, a)
otherwise:
  ws = a * 255
  wd = da * (255 - a)
  w  = ws + wd
  each color channel c:  d.c = div_round(s.c * ws + d.c * wd, w)
  d.a = (w + 127) / 255
```

The canvas starts as all `(0, 0, 0, 0)`.

### 5.3 Blend modes

A blend mode changes the source color before source-over, mixing it with the blend result by backdrop alpha, as in W3C Compositing and Blending:

```
for each color channel c:
  m.c = ((255 - da) * s.c + da * B(d.c, s.c) + 127) / 255
then source-over of (m.r, m.g, m.b, sa) with opacity op over d, as in 5.2
```

For normal, `B(d, s) = s`, so `m.c = (255 * s.c + 127) / 255 = s.c`: exactly the engine's source-over. Over a transparent backdrop (`da = 0`) every mode gives the source color.

Mode numbers are Aseprite's, so imports keep them. Status: "engine" is in `composite.rs` now and in version 2.0 files; "reserved" comes in a later minor version.

| Value | Mode | `B(d, s)` on bytes | PSD key | Status |
| --- | --- | --- | --- | --- |
| 0 | normal | `s` | `norm` | engine |
| 1 | multiply | `mul255(d, s)` | `mul ` | engine |
| 2 | screen | `d + s - mul255(d, s)` | `scrn` | engine |
| 3 | overlay | `hard_light(s, d)`, the arguments swapped | `over` | engine |
| 4 | darken | `min(d, s)` | `dark` | engine |
| 5 | lighten | `max(d, s)` | `lite` | engine |
| 6 | color dodge | `0` if `d == 0`; `255` if `s == 255`; else `min(255, div_round(d * 255, 255 - s))` | `div ` | reserved |
| 7 | color burn | `255` if `d == 255`; `0` if `s == 0`; else `255 - min(255, div_round((255 - d) * 255, s))` | `idiv` | reserved |
| 8 | hard light | `hard_light(d, s)`, below | `hLit` | engine |
| 9 | soft light | needs a square root; an integer square root is planned | `sLit` | reserved |
| 10 | difference | `abs(d - s)` | `diff` | engine |
| 11 | exclusion | `(255 * (d + s) - 2 * d * s + 127) / 255` | `smud` | engine |
| 12 | hue | non-separable; luminance as `(30 r + 59 g + 11 b) / 100` in integers | `hue ` | reserved |
| 13 | saturation | non-separable | `sat ` | reserved |
| 14 | color | non-separable | `colr` | reserved |
| 15 | luminosity | non-separable | `lum ` | reserved |
| 16 | addition | `min(255, d + s)` | `lddg` (linear dodge) | engine |
| 17 | subtract | `max(0, d - s)` | `fsub` | engine |
| 18 | divide | needs a defined result for `s == 0` | `fdiv` | reserved |
| 64 | pass through | groups only: children blend into the backdrop directly | `pass` | reserved |

```
hard_light(d, s) =
  if s <= 127: mul255(d, 2 * s)
  else:        t = 2 * s - 255; d + t - mul255(d, t)
```

Every 2.0 formula stays within 0 to 255; a test over all 65536 `(d, s)` pairs pins that. PSD modes missing here (dissolve, linear burn, darker color, lighter color, vivid light, linear light, pin light, hard mix) are unsupported. An importer reports them and falls back to normal only if the caller allows a lossy import.

Reserved modes get formulas in the minor version that enables them, under the same rule: integers only, defined rounding, a checksum test on native and `wasm32`.

### 5.4 The layer tree

To composite frame `f`, draw the root list onto a transparent canvas. Each list goes bottom to top:

1. Skip invisible layers, layers with opacity 0 and reference layers.
2. A layer at position `p` in its list (0 at the bottom) sorts by `p + z`, then `z`, then `p`, where `z` is the z-index of its cel in frame `f` (0 without a cel, and for groups and adjustments). This follows Aseprite's description of the z-index; its behavior across groups needs checking against Aseprite before 2.0 is frozen.
3. A pixel or tilemap layer without children draws its cel in frame `f`, if any. Per covered canvas pixel, source alpha is `mul255(pixel alpha, mask)`, with `mask` the layer mask value there (255 with no mask or a disabled one), and opacity is `mul255(layer opacity, cel opacity)`. Then 5.3 with the layer's blend mode. Indexed pixels turn into their palette color first; the transparent index draws nothing.
4. A pixel layer with children copies its cel's pixels into a buffer `base`, masked as in step 3 (alpha only, no opacity), and keeps the alpha of every `base` pixel as `clip` before any child draws. Its children then draw into `base` by these same rules, clipped: wherever a layer of the clipped list draws a source pixel with alpha `sa`, that alpha first becomes `mul255(sa, clip)` at that pixel, before 5.3 and before opacity. Each child so blends with the colors of `base` by its own mode and opacity, and never reaches past it; the backdrop below the layer takes no part. A normal group among the children (step 5) passes the same `clip` to its children. An isolated group among them composites its children unclipped into its own buffer, and that buffer is clipped when it is drawn. A child with children of its own clips them to its own pixels, and its `base` is clipped when it is drawn. Then `base` goes into the destination with opacity `mul255(layer opacity, cel opacity)` and the layer's blend mode. With normal children over opaque base pixels this is the same picture as compositing the children on their own first, up to rounding.
5. A group with normal blend passes through at every opacity. Copy the destination into a buffer `q`; the children draw into `q` by these rules, with the `clip` of the list the group is in, if any. Then each destination pixel `p` becomes, with `t = mul255(opacity, mask)` (`mask` 255 with no mask or a disabled one):

   ```
   if t == 255:   p = q
   otherwise:
     wp = (255 - t) * p.a
     wq = t * q.a
     w  = wp + wq
     if w < 128:  p = (0, 0, 0, 0)       the alpha below rounds to 0
     otherwise:
       each color channel c:  p.c = div_round(wp * p.c + wq * q.c, w)
       p.a = (w + 127) / 255
   ```

   At `t = 255` the children draw straight into the destination. In a group without adjustment layers, at `t = 254` every byte is within 1 of `q`, because drawing never lowers alpha there, so `q.a >= p.a`; a palette swap (4.4.2) can lower it. Where `p` and `q` have the same alpha this is the channel mix of step 6; the alpha weights keep a transparent backdrop from darkening the group's colors. Normal children give the same picture as an isolated group, up to rounding. A group with any other mode is isolated: children into a transparent buffer, mask the buffer, draw it with the group's opacity and blend mode (and the `clip` of its list, if any).
6. An adjustment layer computes the adjusted color `q` (4.4.2) for each pixel `p` drawn so far in the buffer its list draws into: the destination, a normal group's copy, an isolated group's buffer or a clipped `base`. With `t = mul255(opacity, mask)`, and inside a clipped list `t = mul255(t, clip)`, each of the four channels becomes `((255 - t) * p.c + t * q.c + 127) / 255`, which is exactly `q` at `t = 255`. If the alpha ends at 0, the pixel is `(0, 0, 0, 0)`. Non-normal blend modes on adjustment layers are reserved.

Pixels outside the canvas are not composited.

### 5.5 What every reader must match

A conforming reader composites every frame of the test corpus (section 11) to the expected bytes, compared as decoded pixels like golden images (decision of 2026-12-17).

## 6. History

### 6.1 What is stored

The engine keeps undo as inverse edits (`history.rs`): the changed rectangle for a pixel edit, a command plus removed data for a structural edit. The file stores something else: a forward log of every step since the document was created, and keyframes, full snapshots that let a reader start in the middle.

The log records results, not algorithm calls. A dithering step stores the changed pixels, not "dither with seed 7", so the log replays to the same bits on any engine version even after an algorithm changes (a breaking change per `docs.md`). Structural operations defined exactly here, such as adding a layer or moving a frame, are stored as commands.

The log gives a timelapse from the file alone (6.5), undo after reopening (an editor rebuilds its stack from the end of the log), and evidence of how the image was made (6.7).

There is one step per user action: a stroke, a fill, a layer move. That matches the engine's undo steps.

### 6.2 Log segments (`hIST`)

The log is split into segments, one `hIST` chunk each, compressed with codec 1. Segments come in step order after all document chunks. A segment may have a keyframe right before it (6.3) and a signature right after it (6.6).

A session runs from opening the document, or from the last save, to the next save. Each session starts a new segment with a session entry, and the last segment of a session ends with a checkpoint. Saving again later appends segments and, unless compaction runs (6.4), never changes the raw payload of earlier ones, so their hashes and signatures stay valid.

Segment header:

| Type | Field | Meaning |
| --- | --- | --- |
| `u64` | first step | number of the first step in this segment; steps count from 1 |
| `u32` | entry count | |
| `u32` | flags | bit 0: steps in this segment were merged by compaction (6.4) |
| 32 bytes | previous hash | SHA-256 of the raw payload of the previous `hIST` chunk; for the first segment, SHA-256 of the raw payload of the first `hKEY` (6.6) |

Then the entries, each starting with a `u8` kind:

| Kind | Entry | Fields |
| --- | --- | --- |
| 0 | session | `str` engine version, for example `0.4.0`; `str` software, empty unless the program sets it; `u64` start time in Unix milliseconds, 0 unless the user turned timing on |
| 1 | step | below |
| 2 | undo | none: undoes the newest step that is not undone, as linear undo does |
| 3 | redo | none |
| 4 | checkpoint | 32 bytes: SHA-256 state hash of the document after the previous entry (6.5) |

Step:

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | delay | milliseconds since the previous step, 0 unless timing is on |
| `u8` | source | 0 tool, 1 import or paste, 2 generated by a library algorithm (conversion, dithering, fill pattern), 3 script or API, 4 history compaction |
| `str` | tool | stable tool id from `octobit-tools`, for example `pencil`, empty when not a tool |
| `u32` | edit count | |
| edits | | below |

Each edit starts with a `u16` op:

| Op | Edit | Fields | Replay |
| --- | --- | --- | --- |
| 1 | pixels | `id` image, `rect` within the image, bytes: the XOR of old and new pixels of the rectangle | `pixel ^= delta` |
| 2 | layer properties | `id` layer, the `LAYR` fields from flags to name | set them |
| 3 | add layer | a full `LAYR` record, `u32` index in the parent list | insert, no cels |
| 4 | remove layer | `id` layer | remove it with its subtree and their cels |
| 5 | move layer | `id` layer, `id` parent, `u32` index counted without the layer | move |
| 6 | insert frame | `u32` index, `u32` duration | insert, no cels |
| 7 | remove frame | `u32` index | remove with its cels |
| 8 | move frame | `u32` from, `u32` to | move with its cels |
| 9 | frame duration | `u32` frame, `u32` duration | set |
| 10 | resize canvas | `u32` width, `u32` height, `i32` dx, `i32` dy | move every cel by `(dx, dy)` and set the size; cels keep their pixels |
| 11 | set cel | a full `CELL` record | add or replace the cel of (layer, frame) |
| 12 | remove cel | `id` cel | remove; the image stays while another cel links to it |
| 13 | add image | an `IMAG` payload, always with storage 0 and all pixels, whatever the size | add |
| 14 | remove image | `id` image | remove; must be unused |
| 15 | set palette | a full `PALT` payload | add or replace |
| 16 | set active palette | `id` palette | set |
| 17 | set header fields | the `HEAD` fields that are not size or ids | set |
| 18-31 | tags, slices, tilesets, user data, masks | one op each to set and remove the object | reserved for the minor version that ships the editor support |

Pixel deltas are XOR because XOR is its own inverse: the same bytes undo and redo the edit, so undo can be rebuilt without storing old pixels, and unchanged pixels are zero bytes that deflate well. Resize moves cels instead of cropping them, as the engine does to keep resize undoable, so the op needs no pixel data.

Replay keeps its own undo and redo stacks, as the editor did. Undo applies the inverse of the newest step not yet undone, which the replayer computes from the state it holds (removed layers included). Redo applies the step again. A new step clears the redo stack, and a keyframe (6.3) clears both.

An unknown op stops replay at that step. The document still opens, since history is ancillary.

### 6.3 Keyframes (`hKEY`)

| Type | Field | Meaning |
| --- | --- | --- |
| `u64` | step | the state after this step; 0 is the state before the first step |
| bytes | document | a complete chunk stream from `HEAD` to `OEND` without a file header and without `iNDX`, `hIST`, `hKEY`, `hSIG` or `pRVW` |

A file with a log must have a first keyframe: the empty document at step 0 for a new document, or the imported state for one opened from a legacy file or `.aseprite`, in which case the first session entry has source "import".

A keyframe sits right before the `hIST` segment that starts after its step. Writers add one when the log since the last keyframe outgrows a keyframe, so seeking never replays much more than one document's worth of data. Keyframes do not nest: a keyframe's chunk stream never contains another keyframe.

### 6.4 Size and privacy

A step stores only changed rectangles, XOR-coded and deflated together with other steps. Rough guess for a 64 x 64 indexed sprite with 3000 strokes of about 10 x 10 pixels: 300 KB raw, well under 100 KB in the file. To be measured on real Studio sessions before 2.0 is frozen.

Compaction, in this order, each kind recorded in the file:

1. Merge consecutive steps of the same source on the same image into one step with the union rectangle, and set segment flag bit 0. The timelapse gets coarser; the end state stays the same.
2. Drop the start: a new first keyframe at step `n` replaces everything before it. An undo after it that would reach past it is rewritten as an explicit step with source "history compaction".
3. Writers cap the log size, by default at 4 times the raw size of the document chunks; the program can change the cap. Above it they apply 1, then 2.

Compaction rewrites segments, so signatures of the sessions it touches are dropped (6.6).

A log shows everything that was ever on the canvas, including deleted drafts or a name or signature painted over, and with timing on, when and how fast someone worked. So timing is off unless the user turns it on for a document; with it off, delays and session start times are 0. The software string is empty unless the program sets it. The library can write a file without `hIST`, `hKEY` and `hSIG` ("save a copy without history"), and an editor should offer that when the user shares or exports.

### 6.5 Replay and timelapse

1. Load the newest keyframe at or before the target step, or the first one for a full timelapse.
2. Apply entries in order: sessions change nothing, steps apply their edits, undo and redo use the stacks from 6.2, checkpoints compare.
3. A checkpoint holds the state hash: SHA-256 over the state's critical chunks in canonical order (section 7), without `iNDX`, each fed as its `tag4` type, its `u32` raw length and its raw payload. Tiles are critical chunks, so they count. A mismatch means replay diverged; the reader stops and reports the step.
4. After the last entry the state must equal the document in the file, otherwise the reader reports "history does not match the document". Document chunks are always the truth, and history never changes what a file shows.

A timelapse renders one frame (frame 0 or the caller's pick) after every step, every `n` steps, or, with timing on, every `t` ms of recorded time. Steps report their changed rectangles, so only those are recomposited. Output goes to the existing GIF writer; video is open decision 1.

### 6.6 Hash chain and signatures

Chunk CRCs catch damage, as in PNG. History also needs to show that nothing was swapped, so it uses SHA-256. Each segment carries the hash of the previous one's raw payload, and the first segment the hash of the first keyframe. The hash of the last segment of a session, the chain hash, thus covers the first keyframe, every earlier step and, through the closing checkpoint, the state at that point. Later keyframes are not in the chain; a reader that checks the chain replays from the first one.

Signing is off by default and turned on by the user. A signed session gets one `hSIG` chunk right after the segment that ends it:

| Type | Field | Meaning |
| --- | --- | --- |
| `u32` | session | the signed session, counting session entries in the log from 1 |
| `u16` | algorithm | 1 Ed25519; other values reserved, for example for ML-DSA |
| `u16` | reserved | zero |
| bytes | public key | `u32` length, then the key; 32 bytes for Ed25519 |
| bytes | signature | `u32` length, then the signature; 64 bytes for Ed25519 |

The signed message is the 10 ASCII bytes `octo hSIG` and a zero byte, the `u32` session number, and the 32-byte chain hash of that session. Ed25519 is pure Ed25519 from RFC 8032. Its signatures are deterministic, so a signed file is still canonical.

`hSIG` is ancillary and public. It is unsafe to copy: it is only meaningful next to the `hIST` chunks it covers, and an editor that changed critical data without knowing history drops those too.

The library never generates or stores keys. To sign, the program passes a 32-byte secret seed for the session being saved. Verification reports each session as unsigned, valid or invalid, with the public key for the last two, and an unknown algorithm as not checked. Signing and verifying need the `sign` feature; without it a reader skips `hSIG` and says signatures were not checked.

What a valid signature adds: the file was saved by whoever holds that key and the history up to that session was not changed after signing. The limits:

- It does not prove that a person drew the image. It proves only that the key holder saved it.
- Anyone can strip `hSIG` chunks, so a missing signature proves nothing.
- A lost key means you cannot keep signing as the same identity. A stolen key lets someone else sign as you.
- Knowing whose key it is needs a public directory outside the format.
- The same public key in several files links them to one author. That is why signing is opt-in.
- Compaction and "save a copy without history" drop the signatures of the old sessions. The next save signs again.
- About 130 bytes per signed session.

### 6.7 Evidence, not proof

A log is a program's claim about how a file was made. Anyone with this document can write a log that replays to any image, say a script that "draws" a generated image pixel by pixel with plausible delays, and signatures do not change that (6.6). The format only promises what a reader can check:

- the log replays to exactly the document in the file (6.5), so the history belongs to this image and was not pasted from another;
- segments are complete and in order (the hash chain) and checkpoints match;
- with signatures, which key saved each signed session, and that the history up to it is unchanged;
- statistics: steps and sessions, share of pixels by source (tool, import or paste, library algorithm, script), tools used, whether compaction merged or dropped steps, and with timing on, active time and pace;
- imported or pasted pixels carry source 1, so a reader can say "40 % of the final pixels were pasted".

It cannot check whether a person or a script made the steps (a modified program writes whatever source and tool it likes), whether timing is real, whether the artist copied or traced an image from outside the file, generated or not, or who made the file. A signature names only the key that saved it.

A contest that bans generative AI can use the log as one signal among others, for example by asking for a timelapse, but not as a verdict. Studio and the docs say "history" and "timelapse", never "proof" or "verified".

## 7. Determinism and canonical writing

A canonical writer produces the same bytes for the same document from the same engine version on every target. octo-lib always writes canonically:

1. Header: lowest possible minor version (3.9), draft flag per build (section 11).
2. Chunk order: `HEAD`, `iNDX`, `PALT` by id, `FRAM`, `LAYR` in tree order, `TSET` by id, `CELL` by (layer tree order, frame), `IMAG` by (first frame that uses it, layer tree order, id), each followed by its `ITIL` chunks in row-major order, `tAGS`, `sLCE` by id, `uSER`, `mETa`, `cPRF`, `vIEW`, `pRVW`, history keyframes and segments in step order with each `hSIG` right after its segment, `OEND`. Images in frame order let a lazy reader stream an animation from the front.
3. `IMAG`, `ITIL`, `hIST`, `hKEY` and `pRVW` use codec 1, the rest codec 0. Deflate is `flate2` with the `miniz_oxide` backend at level 6, one zlib stream per chunk, no dictionary. Its output depends on the implementation and version, so bytes are pinned per engine version, not forever: a checksum test over a written test document fails when a dependency update changes them, and that update goes into the changelog as a deliberate change.
4. Writers add no dates, user names, host names, random ids or library versions on their own. Session entries do carry the engine version, but as part of history, not of the document chunks.
5. Each cel's image is cropped to its visible pixels (indexed pixels other than the transparent index, RGBA pixels with alpha above 0). A cel with none is not written. Linked cels are cropped once, on the shared image. The storage of an image follows from its size after cropping (4.6), always with 256 x 256 tiles, and all-transparent tiles are not written (3.8).
6. RGBA pixels with alpha 0 are written as `(0, 0, 0, 0)`, so documents that look the same are the same bytes. The hidden color of transparent pixels cannot be kept in `.octo`.
7. User data entries sort by (target, sub), property keys by bytes. Ramps and tags keep document order.
8. Unused images are not written. Palettes always are, unused ones included, since the user sees them as objects.
9. No floating point in any chunk the format defines, except `f64` user properties, which are stored bits.

Hashes and checks over document content, the SHA-256 chain and state hashes included, use raw (decompressed) payloads, never stored bytes, so they do not depend on deflate.

## 8. Limits and hostile input

A reader enforces these caps before allocating and returns a typed error, never a panic. Sizes use checked arithmetic, and every count is checked against the bytes left in the payload (count x smallest entry size) before a list is allocated. A writer refuses a document past the same caps, so every file it writes reads back.

| What | Cap | Why |
| --- | --- | --- |
| Canvas | width and height 1 to 65535, at most 64 Mi pixels | the PNG decoder limit (decision of 2026-11-17); covers Aseprite's `WORD` sizes |
| One image | at most 64 Mi pixels; tilemaps at most 16 Mi tiles | |
| Tiles | 256 x 256 in 2.0; an image has at most one `ITIL` per grid cell | one tile decodes to at most 256 KiB |
| All images together | 256 Mi decoded pixels | the legacy reader's limit |
| Chunk raw length | 256 MiB (an RGBA image of 64 Mi pixels) | bounds one allocation |
| Chunks per file | 4 Mi | |
| Layers | 65535; nesting 32 levels | the engine's `MAX_DEPTH` |
| Frames | 65535 | Aseprite's `WORD` frame count |
| Cels | 16 Mi | |
| Palettes | 256, each 1 to 256 colors, ramps 256 per palette | |
| Tilesets | 256; tiles 1 to 1024 pixels per side; 1 Mi tiles per tileset | |
| Tags, slices | 65535 each; slice keys at most the frame count | |
| Strings | names 64 KiB, text and `mETa` values 1 MiB; all strings together 64 MiB, as counted below | many small compressed chunks could otherwise hold 4 GiB of layer names; 64 MiB is one history segment, and room for 65535 layers with names of 1 KiB |
| Unknown chunks safe to copy (3.5) | 256 MiB together, by the raw length they claim; a file past the cap is refused | the cap of one chunk |
| User data | 1 Mi entries in all maps together, nesting 16 levels | Aseprite allows 128 levels; 16 bounds recursion |
| ICC profile | 4 MiB | |
| Preview | 256 x 256 | |
| History | 64 MiB raw per segment, 1 GiB raw for the whole log; keyframes do not nest | a reader that does not replay never decompresses it |
| Signatures | one `hSIG` per session; public key and signature at most 64 KiB each | room for post-quantum algorithms; Ed25519 needs 32 and 64 bytes |

The string total is the sum of the UTF-8 byte lengths, without the length prefixes, of every `str` in the document chunks: names, ramp and color names, map keys and texts at any depth. Strings that a reader parses and drops count. Payloads of unknown chunks and `bytes` values do not. A file over the total is invalid even if a reader that skips some of these chunks cannot notice. `hIST` strings do not count, and the document in each `hKEY` has its own total of 64 MiB.

Decompression always has an output limit of raw length, which stops decompression bombs.

Before building the document, the reader validates the whole structure: unique ids, `ITIL` chunks right after their `IMAG` in row-major order and inside the grid, references resolving to the right kind, parents before children, depth within 32, one cel per (layer, frame), image formats matching layer formats, frame indices below the frame count, tags with `from <= to < frame count`, sorted slice keys, ramp indices within the palette. Indexed pixels are checked against the active palette when an image is decoded, tile references against the tileset size. A lazy reader decodes an image the first time a frame needs it, with the same checks, and reports errors for that image and frame.

CI runs a reader fuzz target on native targets, covering at least the container and structure validation.

## 9. Legacy files (version 1)

### 9.1 Version 1 layout

As written by the TypeScript Studio (`OctoFormat.ts`), big-endian:

| Offset | Type | Field |
| --- | --- | --- |
| 0 | 4 bytes | `OCTO` |
| 4 | `u16` | version, `1` |
| 6 | `u32` | length of the compressed metadata |
| 10 | `u32` | number of blobs |
| 14 | | gzip-compressed UTF-8 JSON metadata |
| | per blob: `u16` id length, id (UTF-8), `u32` PNG length, PNG of the canvas size | |

The metadata holds `id`, `name`, `width`, `height`, `primaryColor`, `secondaryColor`, `colorHistory`, `scale`, `activeLayerIndex`, `documentPalette` and `layers`, a tree of `{id, name, visible, locked, collapsed, opacity, type, children}` listed top to bottom. A pixel layer has at most one blob, keyed by the layer id. The metadata takes at most 16 MiB before compression and holds at most 1 Mi (1,048,576) values, counted as 1 plus each `[`, `{` and `,` outside strings, so the count needs no parser. The blobs hold at most 256 Mi pixels together, each counted at the canvas size.

### 9.2 Detection

`0x4F` (`O`) then `CTO` is version 1. `0x89` then `OCTO\r\n\x1a\n` is version 2. Anything else is not `.octo`. The provisional version 2 with frames on the `feat/octo` branch was never released and is not supported; the "2" in the new header is unrelated.

### 9.3 Mapping into the version 2 model

| Version 1 | Version 2 |
| --- | --- |
| `width`, `height` | `HEAD` width and height |
| `name` | `HEAD` name |
| `id` (project UUID) | dropped, since the format has no random ids; a program may keep it in the document's `uSER` under the key `studio:id` |
| layer tree, top to bottom | `LAYR` records, lists reversed to bottom to top, in tree order |
| layer `id` strings | numbers from 1 in file order, as the `feat/octo` reader does; or the numbers themselves when every id is a number |
| `name`, `visible`, `locked`, `collapsed` | `LAYR` name and flags |
| `opacity` 0 to 1 | `round(clamp(f, 0, 1) x 255)` (decision of 2026-12-23) |
| `type` `pixel` or `group` | kind 0 or 1 |
| children of a pixel layer | children of a pixel layer, clipped (5.4), as in Studio |
| blob PNG of a pixel layer | an RGBA `IMAG` and a `CELL` in frame 0, cropped to visible pixels, tiled when larger than 256 x 256 |
| pixel layer without a blob | no cel |
| one implicit frame | `FRAM` with one frame of 100 ms |
| `documentPalette.colors` (`hex`, `name`) | a `PALT` named `Document`, entries with names; `HEAD.color mode` RGBA, because every legacy layer is RGBA |
| `documentPalette` `id`, `createdAt`, `updatedAt` | dropped (timestamps and random ids) |
| `primaryColor`, `secondaryColor`, `colorHistory`, `scale`, `activeLayerIndex` | `vIEW` |
| a document palette with no colors | a `PALT` with one transparent color, because a palette has at least one color |

The result is an RGBA document that looks exactly like the legacy file. An editor can then offer "convert to indexed", which maps each RGBA layer to the document palette if all its visible colors are in it, and refuses otherwise.

### 9.4 Writing version 1

The engine writes version 1 only for the legacy Studio, until Studio runs on the engine (M3). That works only for a document with one frame, at least one layer, only pixel and group layers, normal blend everywhere, no masks, no adjustment, tilemap or reference layers, no cel or layer offsets Studio cannot show, and cel opacity 255. Indexed layers are written as RGBA PNG. Anything else is an error naming the first feature that does not fit; the writer never drops data silently. Tags, slices, user data and history would be lost, so the writer fails on them unless the caller allows it.

## 10. Decisions

Decided on 2026-12-23 and recorded in the decision log of `docs.md`.

### 10.1 Tiled storage

Large images are stored as 256 x 256 tiles from 2.0 (3.8). Images up to 256 x 256 stay in one piece, so small sprites cost nothing, and large ones cost about 1-3% more bytes. How the engine keeps pixels in memory is a separate question, still open decision 3 in `docs.md`.

### 10.2 History granularity

One step per user action plus keyframes (section 6), matching the engine's undo steps. Snapshots alone would give no replay check, and a time per pixel would make files 10 to 100 times larger.

### 10.3 History when saving and sharing

Saved files keep the log, so undo works after reopening and the evidence stays with the image. Editors offer "save a copy without history", and a size cap with compaction keeps files small (6.4).

### 10.4 Recording time

Off by default, turned on per document. With it off, delays and session start times are 0. A contest that wants pace data can ask entrants to turn it on.

### 10.5 Hashes and signatures

Chunks keep CRC-32 against damage. History uses a SHA-256 chain and SHA-256 state hashes from 2.0, and sessions can be signed with Ed25519, off by default (6.6). The library takes a key seed from the program and never generates or stores keys.

### 10.6 Blend modes in 2.0

The 11 modes marked engine in 5.3, all with integer formulas that can be tested over every input pair. The others stay reserved until each has an exact integer definition.

### 10.7 File extension and MIME type

`.octo` for both versions; the signature bytes tell them apart (9.2). The MIME type is `application/vnd.octobit.octo` from now on. Registering it with IANA comes after 2.0 is frozen at M3 and is the owner's decision then.

### 10.8 No ZIP variant

One chunk stream with the index at the front reads lazily and writes deterministically. ZIP would be a second container with its directory at the end and timestamps to pin. OpenRaster export, for Krita, GIMP and MyPaint, comes later.

### 10.9 Palettes larger than 256 colors

At most 256 colors in 2.0, matching the engine's `u8` indices and PNG and GIF export. Pixel format 4 is reserved for `u16` indices.

### 10.10 Masks per frame

One mask per layer for all frames, as in PSD. A clipped child layer has cels per frame, so it already gives animated masks.

## 11. Implementation plan

This follows the `docs.md` roadmap. Tessera items go first when dates collide; nothing here is a Tessera need.

Until the format is frozen, writers set the draft flag (header bit 0), and release readers open draft files only when the caller asks, so drafts do not spread as if stable.

M1 (document, layers, frames, history, compositing, legacy `.octo`):

- Version 1 read and write: the `feat/octo` pull request, reduced to version 1 as decided.
- Container: header, chunks, CRC, codecs 0 and 1, `iNDX`, `OEND`, limits, typed errors, a fuzz target.
- Tiled storage with `ITIL`, together with the container.
- Chunks for what the engine has now: `HEAD`, `PALT` (one palette, names), `FRAM`, `LAYR` (pixel and group, opacity, blend normal), `CELL`, `IMAG` (RGBA), `mETa`, `vIEW`. Canonical writer with a checksum test.
- A test corpus in `tests/octo/`: files plus expected composites as golden PNGs, usable by a second implementation.
- Engine changes the format needs and `octobit-core` wants anyway: a document palette, indexed cels, cels with their own position and size, linked cels, cel opacity. They change the public API of `Document`, so they land before 1.0.

M2 (`octobit-tools` and `octobit-editor`):

- History log, with the facade, since the editor knows steps, tools and sources: `hIST`, `hKEY`, replay, checkpoints, timelapse to GIF, undo rebuilt from the log, "save a copy without history".
- The SHA-256 hash chain, and `hSIG` signing and verification behind the `sign` feature.
- Tags, slices, user data, ramps, alternate palettes, palette swap and remap adjustments, layer masks, the 11 blend modes, reference layers.
- `pRVW` and `cPRF`.

M3 (Studio Beta):

- Studio saves version 2 and opens version 1. The parity checklist includes round trips of every legacy file in the compatibility corpus.
- Freeze 2.0 with octo-lib 1.0: clear the draft flag, publish this document as final.

After M3:

- Tilemaps and tilesets, once tilemap tools exist.
- `.aseprite` import into this model through an existing crate, behind a feature.
- Reserved blend modes and adjustments, each in a minor version.
- OpenRaster export.

## 12. Sources

Read on 2026-12-23:

- Aseprite file format specification: https://github.com/aseprite/aseprite/blob/main/docs/ase-file-specs.md (header, chunks, cel types, linked cels, tags, palette, user data and property types, slices, tilesets, tile bit masks, color profile, external files, z-index note).
- Adobe Photoshop File Formats Specification: https://www.adobe.com/devnet-apps/photoshop/fileformatashtml/ (file sections, layer records, blend mode keys, layer mask data, adjustment layer keys, section dividers, compression, PSD and PSB limits). Read up to about 100,000 of 121,000 characters; the rest covers later additional layer information keys.
- PNG Specification, third edition: https://www.w3.org/TR/png-3/ (signature, chunk layout, CRC-32, chunk naming bits, unknown chunks, deflate). It does not explain each signature byte; the rationale in 3.3 is the widely documented PNG rationale, not from that page.
- OpenRaster 0.0.6: https://www.openraster.org/, https://www.openraster.org/baseline/file-layout-spec.html and https://www.openraster.org/baseline/layer-stack-spec.html (ZIP layout, `stack.xml`, composite operations).
- W3C Compositing and Blending Level 1: https://www.w3.org/TR/compositing-1/ (blend functions, mixing by backdrop alpha, source-over).
- octo-lib: `docs.md`, `crates/octobit-core/src/{composite.rs,document.rs,history.rs,palette.rs,indexed.rs,rgba.rs}` on `main`, `crates/octobit-core/src/octo.rs` on `feat/octo`, and Studio's `OctoFormat.ts`, `Project.ts` and `Palette.ts`.
