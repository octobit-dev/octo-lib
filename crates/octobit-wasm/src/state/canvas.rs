//! The canvas API of the main entry: indexed canvases, PNG, templates, masks, palette files,
//! lines and lint.

use octobit_core::palette_file::{self, PaletteFileError};
use octobit_core::png::PngError;
use octobit_core::{
    Connectivity, IndexedBuffer, Mask, Palette, PixelChange, Rgba8, RgbaBuffer, Shape, Template,
    line, png,
};
use octobit_lint::{Finding, PaletteFinding, Rule};
use octobit_pixel::{Dither, OutlineSide, downscale, generate_palette, map_to_palette, outline};

use super::{
    SMALL, State, address, output_len, palette_len, put_palette, put_words, reserve, room,
};
use crate::Code;

/// A canvas: palette indices and the palette they refer to. Every index is inside the palette.
pub(crate) struct Canvas {
    pixels: IndexedBuffer,
    palette: Palette,
}

impl State {
    /// Creates a canvas filled with index 0. The palette is the first `colors` RGBA colors of
    /// the byte input.
    pub(crate) fn canvas_new(&mut self, width: u32, height: u32, colors: u32) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let pixels = IndexedBuffer::new(width, height, 0)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Creates a canvas from palette indices. The byte input holds `colors` RGBA colors, then
    /// `width * height` indices, row by row. An index outside the palette is
    /// [`Code::IndexOutOfPalette`].
    pub(crate) fn canvas_from_pixels(
        &mut self,
        width: u32,
        height: u32,
        colors: u32,
    ) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let len = (width as usize)
            .checked_mul(height as usize)
            .ok_or(Code::OutOfMemory)?;
        let start = palette_len(colors)?;
        let end = start.checked_add(len).ok_or(Code::OutOfMemory)?;
        let indices = self.input.get(start..end).ok_or(Code::InvalidArgument)?;
        let limit = palette.colors().len();
        if indices.iter().any(|&index| usize::from(index) >= limit) {
            return Err(Code::IndexOutOfPalette);
        }
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(len)
            .map_err(|_| Code::OutOfMemory)?;
        pixels.extend_from_slice(indices);
        let pixels = IndexedBuffer::from_pixels(width, height, pixels)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    pub(crate) fn free(&mut self, canvas: i32) -> Result<i32, Code> {
        self.canvases.remove(canvas).map(|_| 0)
    }

    pub(crate) fn canvas(&self, canvas: i32) -> Result<&Canvas, Code> {
        self.canvases.get(canvas)
    }

    fn input_prefix(&self, len: u32) -> Result<&[u8], Code> {
        self.input.get(..len as usize).ok_or(Code::InvalidArgument)
    }

    /// Applies `count` changes from the word input, three words each: x, y and palette index.
    /// Either every change is valid and applied, or none is. Returns 1 and puts the rectangle
    /// around the changed positions into the output as four little-endian `u32` (x, y, width,
    /// height), or returns 0 for an empty batch.
    pub(crate) fn canvas_apply(&mut self, canvas: i32, count: u32) -> Result<i32, Code> {
        let len = (count as usize)
            .checked_mul(3)
            .ok_or(Code::InvalidArgument)?;
        let (changes, _) = self
            .words
            .get(..len)
            .ok_or(Code::InvalidArgument)?
            .as_chunks::<3>();
        let target = self.canvases.get_mut(canvas)?;
        let (width, height) = (target.pixels.width(), target.pixels.height());
        let colors = target.palette.colors().len() as u32;

        let mut bounds: Option<[u32; 4]> = None;
        for &[x, y, index] in changes {
            if x >= width || y >= height {
                return Err(Code::OutOfBounds);
            }
            if index >= colors {
                return Err(Code::IndexOutOfPalette);
            }
            bounds = Some(match bounds {
                None => [x, y, x, y],
                Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
            });
        }
        let Some([x0, y0, x1, y1]) = bounds else {
            return Ok(0);
        };
        self.output.clear();
        reserve(&mut self.output, 16)?;
        for &[x, y, index] in changes {
            target.pixels.set(x, y, index as u8)?;
        }
        for word in [x0, y0, x1 - x0 + 1, y1 - y0 + 1] {
            self.output.extend(word.to_le_bytes());
        }
        Ok(1)
    }

    /// Puts the RGBA colors of a rectangle of the canvas into the output, row by row, and
    /// returns their length in bytes.
    pub(crate) fn canvas_rgba(
        &mut self,
        canvas: i32,
        [x, y, width, height]: [u32; 4],
    ) -> Result<i32, Code> {
        let source = self.canvases.get(canvas)?;
        let right = x.checked_add(width).ok_or(Code::OutOfBounds)?;
        let bottom = y.checked_add(height).ok_or(Code::OutOfBounds)?;
        if width == 0 || height == 0 {
            return Err(Code::InvalidArgument);
        }
        if right > source.pixels.width() || bottom > source.pixels.height() {
            return Err(Code::OutOfBounds);
        }
        let len = rgba_len(width, height).ok_or(Code::OutOfMemory)?;
        self.output.clear();
        self.output
            .try_reserve_exact(len)
            .map_err(|_| Code::OutOfMemory)?;
        let colors = source.palette.colors();
        let row_len = source.pixels.width() as usize;
        let rows = source.pixels.pixels().chunks_exact(row_len);
        for row in rows.skip(y as usize).take(height as usize) {
            let cells = row.get(x as usize..right as usize).unwrap_or_default();
            for &index in cells {
                let color = colors
                    .get(usize::from(index))
                    .copied()
                    .unwrap_or(Rgba8::TRANSPARENT);
                self.output.extend([color.r, color.g, color.b, color.a]);
            }
        }
        output_len(&self.output)
    }

    /// Returns the address of the canvas indices, `width * height` bytes, row by row.
    pub(crate) fn canvas_pixels(&self, canvas: i32) -> Result<u32, Code> {
        Ok(address(self.canvases.get(canvas)?.pixels.pixels()))
    }

    /// Puts the palette as RGBA bytes into the output and returns their length.
    pub(crate) fn canvas_palette(&mut self, canvas: i32) -> Result<i32, Code> {
        let palette = &self.canvases.get(canvas)?.palette;
        put_palette(&mut self.output, palette)
    }

    /// Puts the canvas as an indexed PNG into the output and returns its length. A canvas of
    /// more than 64 Mi pixels is [`Code::InvalidArgument`].
    pub(crate) fn canvas_encode_png(&mut self, canvas: i32) -> Result<i32, Code> {
        let source = self.canvases.get(canvas)?;
        self.output =
            png::encode_indexed(&source.pixels, &source.palette).map_err(|error| match error {
                PngError::TooLarge { .. } => Code::InvalidArgument,
                error => error.into(),
            })?;
        output_len(&self.output)
    }

    /// Creates a canvas from an indexed PNG, the first `len` bytes of the byte input.
    pub(crate) fn canvas_decode_png(&mut self, len: u32) -> Result<i32, Code> {
        let (pixels, palette) = png::decode_indexed(self.input_prefix(len)?)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Turns an RGBA image from the byte input into a new canvas in the palette of `canvas`:
    /// downscaled to `width` x `height` if it is larger, then mapped to the palette. The input
    /// is used up.
    pub(crate) fn canvas_template(
        &mut self,
        canvas: i32,
        [source_width, source_height]: [u32; 2],
        [width, height]: [u32; 2],
        dither: u32,
    ) -> Result<i32, Code> {
        let dither = match dither {
            0 => Dither::None,
            1 => Dither::Bayer,
            2 => Dither::FloydSteinberg,
            _ => return Err(Code::InvalidArgument),
        };
        let palette = self.canvases.get(canvas)?.palette.clone();
        let image = self.take_rgba(source_width, source_height)?;
        let small = if (width, height) == (source_width, source_height) {
            image
        } else {
            downscale(&image, width, height)?
        };
        let pixels = map_to_palette(&small, &palette, dither)?;
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Takes an RGBA image of `width` x `height` from the start of the byte input. The input
    /// is used up.
    fn take_rgba(&mut self, width: u32, height: u32) -> Result<RgbaBuffer, Code> {
        let mut bytes = std::mem::take(&mut self.input);
        let len = rgba_len(width, height).ok_or(Code::InvalidArgument)?;
        if bytes.len() < len {
            return Err(Code::InvalidArgument);
        }
        bytes.truncate(len);
        Ok(RgbaBuffer::from_bytes(width, height, bytes)?)
    }

    /// Puts the mask of a canvas shape into the output, one byte per pixel (1 usable, 0 not),
    /// row by row, and returns the length. `shape` is 0 for full, 1 for square, 2 for circle
    /// and 3 for triangle.
    pub(crate) fn mask(&mut self, width: u32, height: u32, shape: u32) -> Result<i32, Code> {
        let shape = match shape {
            0 => Shape::Full,
            1 => Shape::Square,
            2 => Shape::Circle,
            3 => Shape::Triangle,
            _ => return Err(Code::InvalidArgument),
        };
        let mask = Mask::new(width, height, shape)?;
        put_bytes(&mut self.output, mask.as_bytes())
    }

    /// Puts the mask of the RGBA image in the byte input into the output, like [`Self::mask`]:
    /// a pixel is usable when its alpha is 128 or more. The input is used up.
    pub(crate) fn mask_from_alpha(&mut self, width: u32, height: u32) -> Result<i32, Code> {
        let mask = Mask::from_alpha(&self.take_rgba(width, height)?)?;
        put_bytes(&mut self.output, mask.as_bytes())
    }

    /// Reads a palette file from the first `len` bytes of the byte input, UTF-8 text in any
    /// format that `palette_file::read` detects. Puts the colors as RGBA bytes into the output
    /// and returns their length. A file error puts its message into the output instead.
    pub(crate) fn palette_read(&mut self, len: u32) -> Result<i32, Code> {
        let text =
            std::str::from_utf8(self.input_prefix(len)?).map_err(|_| Code::InvalidArgument)?;
        match palette_file::read(text) {
            Ok(palette) => put_palette(&mut self.output, &palette),
            Err(error) => Err(self.palette_file_error(&error)),
        }
    }

    /// Writes the first `colors` RGBA colors of the byte input as a palette file and puts its
    /// UTF-8 text into the output. `format` is 0 for HEX, 1 for GPL and 2 for PAL. For GPL the
    /// `name_len` bytes after the colors are the palette name, UTF-8; other formats ignore it.
    pub(crate) fn palette_write(
        &mut self,
        format: u32,
        colors: u32,
        name_len: u32,
    ) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let text = match format {
            0 => palette_file::write_hex(&palette),
            1 => {
                let start = palette_len(colors)?;
                let end = start
                    .checked_add(name_len as usize)
                    .ok_or(Code::InvalidArgument)?;
                let name = self.input.get(start..end).ok_or(Code::InvalidArgument)?;
                let name = std::str::from_utf8(name).map_err(|_| Code::InvalidArgument)?;
                room(SMALL.saturating_add(name.len().saturating_mul(4)))?;
                palette_file::write_gpl(&palette, name)
            }
            2 => palette_file::write_pal(&palette)
                .map_err(|error| self.palette_file_error(&error))?,
            _ => return Err(Code::InvalidArgument),
        };
        self.output = text.into_bytes();
        output_len(&self.output)
    }

    /// Puts the message of a palette file error into the output and returns its code.
    fn palette_file_error(&mut self, error: &PaletteFileError) -> Code {
        self.output = error.to_string().into_bytes();
        Code::InvalidPaletteFile
    }

    /// Compares `canvas` with the canvas `template` placed at (`x`, `y`). `skip` is a palette
    /// index of the template that does not count, or 256 for none. Puts the matched and total
    /// counts, then x, y and index of every remaining pixel into the word output, and returns
    /// the number of words.
    pub(crate) fn canvas_progress(
        &mut self,
        canvas: i32,
        template: i32,
        [x, y]: [u32; 2],
        skip: u32,
    ) -> Result<i32, Code> {
        let target = &self.canvases.get(canvas)?.pixels;
        let image = &self.canvases.get(template)?.pixels;
        let progress = placed(image, [x, y], skip)?.progress(target)?;
        let counts = [progress.matched, progress.total].map(u32::try_from);
        let [Ok(matched), Ok(total)] = counts else {
            return Err(Code::OutOfMemory);
        };
        put_changes(
            &mut self.word_output,
            &[matched, total],
            &progress.remaining,
        )
    }

    /// Finds the pixels of `canvas` that matched the canvas `template` at (`x`, `y`) in an
    /// earlier snapshot and differ now. The snapshot is the byte input, exactly
    /// `width * height` palette indices row by row; it is used up. Puts x, y and template
    /// index of every damaged pixel into the word output and returns the number of words.
    pub(crate) fn canvas_damage(
        &mut self,
        canvas: i32,
        template: i32,
        [x, y]: [u32; 2],
        skip: u32,
    ) -> Result<i32, Code> {
        let after = &self.canvases.get(canvas)?.pixels;
        let image = &self.canvases.get(template)?.pixels;
        let template = placed(image, [x, y], skip)?;
        let (width, height) = (after.width(), after.height());
        let before = IndexedBuffer::from_pixels(width, height, std::mem::take(&mut self.input))
            .map_err(|_| Code::InvalidArgument)?;
        let changes = template.damage(&before, after)?;
        put_changes(&mut self.word_output, &[], &changes)
    }

    /// Puts the pixels of the line from (`x0`, `y0`) to (`x1`, `y1`), both included, into the
    /// word output as x, y pairs in drawing order, and returns the number of words. The
    /// words hold signed coordinates in two's complement. A line whose number of words does not
    /// fit in the returned `i32` fails before any is written.
    pub(crate) fn line(&mut self, [x0, y0, x1, y1]: [i32; 4]) -> Result<i32, Code> {
        let pixels = line((x0, y0), (x1, y1));
        let len = pixels
            .size_hint()
            .1
            .and_then(|len| len.checked_mul(2))
            .filter(|&len| i32::try_from(len).is_ok())
            .ok_or(Code::OutOfMemory)?;
        self.word_output.clear();
        self.word_output
            .try_reserve_exact(len)
            .map_err(|_| Code::OutOfMemory)?;
        for (x, y) in pixels {
            self.word_output
                .extend_from_slice(&[x.cast_unsigned(), y.cast_unsigned()]);
        }
        output_len(&self.word_output)
    }

    /// Decodes any PNG from the first `len` bytes of the byte input. Puts its width and height
    /// as little-endian `u32`, then its RGBA bytes, into the output and returns the length.
    pub(crate) fn decode_png(&mut self, len: u32) -> Result<i32, Code> {
        let image = png::decode_rgba(self.input_prefix(len)?)?;
        let bytes = image.as_bytes();
        self.output.clear();
        self.output
            .try_reserve_exact(bytes.len().saturating_add(8))
            .map_err(|_| Code::OutOfMemory)?;
        self.output.extend(image.width().to_le_bytes());
        self.output.extend(image.height().to_le_bytes());
        self.output.extend(bytes);
        output_len(&self.output)
    }

    /// Draws a 1-pixel outline of palette index `index` around the shapes of `canvas`, every
    /// pixel whose index is not `transparent`, into a new canvas with the same palette.
    /// `side` is 0 for outside and 1 for inside, `connectivity` 0 for four and 1 for eight
    /// neighbours. Both indices must be in the palette.
    pub(crate) fn canvas_outline(
        &mut self,
        canvas: i32,
        [index, transparent]: [u32; 2],
        side: u32,
        connectivity: u32,
    ) -> Result<i32, Code> {
        let side = match side {
            0 => OutlineSide::Outside,
            1 => OutlineSide::Inside,
            _ => return Err(Code::InvalidArgument),
        };
        let connectivity = connectivity_from(connectivity)?;
        let source = self.canvases.get(canvas)?;
        let colors = source.palette.colors().len() as u32;
        if index >= colors || transparent >= colors {
            return Err(Code::IndexOutOfPalette);
        }
        // Both are below `colors`, which is at most 256.
        let (index, transparent) = (index as u8, transparent as u8);
        let pixels = outline(&source.pixels, index, transparent, side, connectivity)?;
        let palette = source.palette.clone();
        self.canvases.insert(Canvas { pixels, palette })
    }

    /// Replaces the palette of `canvas` with the first `colors` RGBA colors of the byte input.
    /// With `remap_len` above 0, the `remap_len` bytes after the colors are a table of new
    /// indices, and every pixel takes the entry at its old index. Either every new index is in
    /// the new palette and the canvas changes, or nothing changes.
    pub(crate) fn canvas_set_palette(
        &mut self,
        canvas: i32,
        colors: u32,
        remap_len: u32,
    ) -> Result<i32, Code> {
        let palette = self.input_palette(colors)?;
        let start = palette_len(colors)?;
        let end = start
            .checked_add(remap_len as usize)
            .ok_or(Code::InvalidArgument)?;
        let remap = self.input.get(start..end).ok_or(Code::InvalidArgument)?;
        let target = self.canvases.get_mut(canvas)?;
        let len = palette.colors().len();
        let pixels = if remap.is_empty() {
            if target
                .pixels
                .pixels()
                .iter()
                .any(|&i| usize::from(i) >= len)
            {
                return Err(Code::IndexOutOfPalette);
            }
            None
        } else {
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(target.pixels.pixels().len())
                .map_err(|_| Code::OutOfMemory)?;
            for &old in target.pixels.pixels() {
                let new = *remap.get(usize::from(old)).ok_or(Code::InvalidArgument)?;
                if usize::from(new) >= len {
                    return Err(Code::IndexOutOfPalette);
                }
                pixels.push(new);
            }
            let (width, height) = (target.pixels.width(), target.pixels.height());
            Some(IndexedBuffer::from_pixels(width, height, pixels)?)
        };
        if let Some(pixels) = pixels {
            target.pixels = pixels;
        }
        target.palette = palette;
        Ok(0)
    }

    /// Picks a palette of at most `colors` colors for the RGBA image of `width` x `height` in
    /// the byte input. Puts the colors as RGBA bytes into the output and returns their length.
    /// The input is used up.
    pub(crate) fn generate_palette(
        &mut self,
        width: u32,
        height: u32,
        colors: u32,
    ) -> Result<i32, Code> {
        let image = self.take_rgba(width, height)?;
        let palette = generate_palette(&image, colors as usize)?;
        put_palette(&mut self.output, &palette)
    }

    /// Runs a lint rule on a canvas: 0 orphan pixels, 2 doubles or 3 unused colors. Puts x
    /// and y of every pixel finding, or the index of every unused color, into the word output
    /// and returns the number of words.
    pub(crate) fn canvas_lint(&mut self, canvas: i32, rule: u32) -> Result<i32, Code> {
        let source = self.canvases.get(canvas)?;
        match rule_from(rule)? {
            Rule::OrphanPixel => put_findings(
                &mut self.word_output,
                &octobit_lint::orphan_pixels(&source.pixels)?,
            ),
            Rule::DoublePixel => put_findings(
                &mut self.word_output,
                &octobit_lint::double_pixels(&source.pixels)?,
            ),
            Rule::UnusedColor => {
                let findings = octobit_lint::unused_colors(&source.pixels, &source.palette);
                put_words(
                    &mut self.word_output,
                    findings.iter().map(|f| u32::from(f.index)),
                    findings.len(),
                )
            }
            _ => Err(Code::InvalidArgument),
        }
    }

    /// Fixes `count` findings of a lint rule on a canvas: 0 orphan pixels or 2 doubles. The
    /// findings are x, y pairs in the word input, each inside the canvas. Puts x, y and index
    /// of every change into the word output and returns the number of words.
    pub(crate) fn canvas_fix(&mut self, canvas: i32, rule: u32, count: u32) -> Result<i32, Code> {
        let source = self.canvases.get(canvas)?;
        let rule = rule_from(rule)?;
        let size = [source.pixels.width(), source.pixels.height()];
        let fix = match rule {
            Rule::OrphanPixel => octobit_lint::fix_orphan_pixels,
            Rule::DoublePixel => octobit_lint::fix_double_pixels,
            _ => return Err(Code::InvalidArgument),
        };
        let findings = pixel_findings(&self.words, count, rule, size)?;
        put_changes(&mut self.word_output, &[], &fix(&source.pixels, &findings)?)
    }

    /// Runs a lint rule on the RGBA image of `width` x `height` at the start of the byte
    /// input: 1 off-palette, with the `colors` RGBA colors after the image as the palette, or
    /// 5 semi-transparent pixels, which ignores `colors`. Puts x and y of every finding into
    /// the word output and returns the number of words. The input is used up.
    pub(crate) fn rgba_lint(
        &mut self,
        [width, height]: [u32; 2],
        colors: u32,
        rule: u32,
    ) -> Result<i32, Code> {
        let rule = rule_from(rule)?;
        let palette = self.rgba_rule_palette(rule, [width, height], colors)?;
        let image = self.take_rgba(width, height)?;
        let findings = match palette {
            Some(palette) => octobit_lint::off_palette(&image, &palette)?,
            None => octobit_lint::semi_transparent_pixels(&image)?,
        };
        put_findings(&mut self.word_output, &findings)
    }

    /// Fixes `count` findings of a lint rule on an RGBA image, with the image, the palette and
    /// the rule as in [`Self::rgba_lint`] and the findings as x, y pairs in the word input,
    /// each inside the image. Puts x, y, red, green, blue and alpha of every change into the
    /// word output and returns the number of words. The input is used up.
    pub(crate) fn rgba_fix(
        &mut self,
        [width, height]: [u32; 2],
        colors: u32,
        [rule, count]: [u32; 2],
    ) -> Result<i32, Code> {
        let rule = rule_from(rule)?;
        let palette = self.rgba_rule_palette(rule, [width, height], colors)?;
        let findings = pixel_findings(&self.words, count, rule, [width, height])?;
        let image = self.take_rgba(width, height)?;
        let changes = match palette {
            Some(palette) => octobit_lint::fix_off_palette(&image, &palette, &findings)?,
            None => octobit_lint::fix_semi_transparent_pixels(&image, &findings)?,
        };
        put_words(
            &mut self.word_output,
            changes.iter().flat_map(|c| {
                let Rgba8 { r, g, b, a } = c.color;
                [c.x, c.y, r.into(), g.into(), b.into(), a.into()]
            }),
            changes.len().saturating_mul(6),
        )
    }

    /// The palette an RGBA rule needs: off-palette reads it from after the image in the byte
    /// input, semi-transparent pixels need none. Other rules are an error.
    fn rgba_rule_palette(
        &self,
        rule: Rule,
        [width, height]: [u32; 2],
        colors: u32,
    ) -> Result<Option<Palette>, Code> {
        match rule {
            Rule::OffPalette => {
                let start = rgba_len(width, height).ok_or(Code::InvalidArgument)?;
                self.input_palette_at(start, colors).map(Some)
            }
            Rule::SemiTransparentPixel => Ok(None),
            _ => Err(Code::InvalidArgument),
        }
    }

    /// Finds near-duplicate pairs in the first `colors` RGBA colors of the byte input, closer
    /// than `threshold` in OKLab. Puts the lower and higher index of every pair into the word
    /// output and returns the number of words. `threshold` must be 0 or more.
    pub(crate) fn near_duplicate_colors(
        &mut self,
        colors: u32,
        threshold: f64,
    ) -> Result<i32, Code> {
        if threshold.is_nan() || threshold < 0.0 {
            return Err(Code::InvalidArgument);
        }
        let palette = self.input_palette(colors)?;
        let findings = octobit_lint::near_duplicate_colors(&palette, f32_threshold(threshold))?;
        put_words(
            &mut self.word_output,
            findings
                .iter()
                .flat_map(|f| [f.index, f.other.unwrap_or(f.index)].map(u32::from)),
            findings.len().saturating_mul(2),
        )
    }

    /// Fixes `count` findings of a palette rule on the first `colors` RGBA colors of the byte
    /// input: 3 unused colors, one index per finding in the word input, or 4 near duplicates,
    /// two indices per finding in either order. Every index must be in the palette. Puts the
    /// table of new indices, 256 bytes, then the new palette as RGBA bytes into the output and
    /// returns the length.
    pub(crate) fn palette_fix(&mut self, colors: u32, rule: u32, count: u32) -> Result<i32, Code> {
        let rule = rule_from(rule)?;
        let width = match rule {
            Rule::UnusedColor => 1,
            Rule::NearDuplicateColor => 2,
            _ => return Err(Code::InvalidArgument),
        };
        let palette = self.input_palette(colors)?;
        let len = (count as usize)
            .checked_mul(width)
            .ok_or(Code::InvalidArgument)?;
        let words = self.words.get(..len).ok_or(Code::InvalidArgument)?;
        let mut findings = Vec::new();
        findings
            .try_reserve_exact(count as usize)
            .map_err(|_| Code::OutOfMemory)?;
        let size = palette.colors().len();
        for finding in words.chunks_exact(width) {
            let mut indices = [0u8; 2];
            for (slot, &word) in indices.iter_mut().zip(finding) {
                *slot = u8::try_from(word)
                    .ok()
                    .filter(|&i| usize::from(i) < size)
                    .ok_or(Code::IndexOutOfPalette)?;
            }
            let [a, b] = indices;
            findings.push(PaletteFinding {
                rule,
                index: if width == 1 { a } else { a.min(b) },
                other: (width == 2).then(|| a.max(b)),
            });
        }
        let fix = match rule {
            Rule::UnusedColor => octobit_lint::fix_unused_colors(&palette, &findings),
            _ => octobit_lint::fix_near_duplicate_colors(&palette, &findings),
        };
        self.output.clear();
        self.output.extend_from_slice(&fix.remap);
        for c in fix.palette.colors() {
            self.output.extend_from_slice(&[c.r, c.g, c.b, c.a]);
        }
        output_len(&self.output)
    }
}

impl Canvas {
    pub(crate) fn width(&self) -> u32 {
        self.pixels.width()
    }

    pub(crate) fn height(&self) -> u32 {
        self.pixels.height()
    }

    pub(crate) fn get(&self, x: u32, y: u32) -> Result<u8, Code> {
        self.pixels.get(x, y).ok_or(Code::OutOfBounds)
    }
}

/// The length in bytes of an RGBA image of `width` x `height`, or `None` if it does not fit in
/// `usize`, which on `wasm32` has 32 bits.
fn rgba_len(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// `threshold` as an `f32`. A positive threshold that is too small for `f32` becomes the
/// smallest positive `f32` instead of 0, so exact duplicates still count as pairs.
fn f32_threshold(threshold: f64) -> f32 {
    let narrow = threshold as f32;
    if threshold > 0.0 && narrow == 0.0 {
        f32::from_bits(1)
    } else {
        narrow
    }
}

/// Replaces `output` with a copy of `bytes` and returns the length.
fn put_bytes(output: &mut Vec<u8>, bytes: &[u8]) -> Result<i32, Code> {
    output.clear();
    output
        .try_reserve_exact(bytes.len())
        .map_err(|_| Code::OutOfMemory)?;
    output.extend_from_slice(bytes);
    output_len(output)
}

/// Replaces `output` with `head`, then x, y and index of every change, and returns the number
/// of words.
fn put_changes(output: &mut Vec<u32>, head: &[u32], changes: &[PixelChange]) -> Result<i32, Code> {
    let len = changes
        .len()
        .checked_mul(3)
        .and_then(|len| len.checked_add(head.len()))
        .ok_or(Code::OutOfMemory)?;
    output.clear();
    output
        .try_reserve_exact(len)
        .map_err(|_| Code::OutOfMemory)?;
    output.extend_from_slice(head);
    for change in changes {
        output.extend_from_slice(&[change.x, change.y, u32::from(change.index)]);
    }
    output_len(output)
}

/// The lint rule with number `code`, in the order of [`Rule`]: 0 orphan pixel, 1 off-palette,
/// 2 double pixel, 3 unused color, 4 near-duplicate color, 5 semi-transparent pixel.
fn rule_from(code: u32) -> Result<Rule, Code> {
    Ok(match code {
        0 => Rule::OrphanPixel,
        1 => Rule::OffPalette,
        2 => Rule::DoublePixel,
        3 => Rule::UnusedColor,
        4 => Rule::NearDuplicateColor,
        5 => Rule::SemiTransparentPixel,
        _ => return Err(Code::InvalidArgument),
    })
}

/// 0 for four neighbours, 1 for eight.
fn connectivity_from(code: u32) -> Result<Connectivity, Code> {
    match code {
        0 => Ok(Connectivity::Four),
        1 => Ok(Connectivity::Eight),
        _ => Err(Code::InvalidArgument),
    }
}

/// Reads `count` findings of `rule` from `words`, x and y each. Every finding must lie inside
/// an image of `width` x `height`.
fn pixel_findings(
    words: &[u32],
    count: u32,
    rule: Rule,
    [width, height]: [u32; 2],
) -> Result<Vec<Finding>, Code> {
    let len = (count as usize)
        .checked_mul(2)
        .ok_or(Code::InvalidArgument)?;
    let (pairs, _) = words
        .get(..len)
        .ok_or(Code::InvalidArgument)?
        .as_chunks::<2>();
    let mut findings = Vec::new();
    findings
        .try_reserve_exact(pairs.len())
        .map_err(|_| Code::OutOfMemory)?;
    for &[x, y] in pairs {
        if x >= width || y >= height {
            return Err(Code::OutOfBounds);
        }
        findings.push(Finding { rule, x, y });
    }
    Ok(findings)
}

/// Replaces `output` with x and y of every finding and returns the number of words.
fn put_findings(output: &mut Vec<u32>, findings: &[Finding]) -> Result<i32, Code> {
    put_words(
        output,
        findings.iter().flat_map(|f| [f.x, f.y]),
        findings.len().saturating_mul(2),
    )
}

/// A template placed at (`x`, `y`). `skip` is a palette index that does not count, or 256 for
/// none.
fn placed(image: &IndexedBuffer, [x, y]: [u32; 2], skip: u32) -> Result<Template<'_>, Code> {
    let template = Template::new(image, x, y);
    match skip {
        256 => Ok(template),
        _ => Ok(template.skip(u8::try_from(skip).map_err(|_| Code::InvalidArgument)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: [u8; 4] = [0, 0, 0, 255];
    const WHITE: [u8; 4] = [255, 255, 255, 255];

    fn state_with_canvas(width: u32, height: u32) -> (State, i32) {
        let mut state = State::new();
        state.input(8).unwrap();
        state.input[..8].copy_from_slice(&[BLACK, WHITE].concat());
        let canvas = state.canvas_new(width, height, 2).unwrap();
        (state, canvas)
    }

    fn apply(state: &mut State, canvas: i32, changes: &[u32]) -> Result<i32, Code> {
        state.words(changes.len() as u32).unwrap();
        state.words.copy_from_slice(changes);
        state.canvas_apply(canvas, changes.len() as u32 / 3)
    }

    fn output_words(state: &State) -> Vec<u32> {
        let (words, _) = state.output.as_chunks::<4>();
        words.iter().map(|&w| u32::from_le_bytes(w)).collect()
    }

    #[test]
    fn from_pixels_takes_colors_then_indices() {
        let mut state = State::new();
        let input = [BLACK.as_slice(), &WHITE, &[0, 1, 1, 1, 0, 0]].concat();
        set_input(&mut state, &input);
        let canvas = state.canvas_from_pixels(3, 2, 2).unwrap();
        let made = state.canvas(canvas).unwrap();
        assert_eq!((made.width(), made.height()), (3, 2));
        assert_eq!(made.pixels.pixels(), [0, 1, 1, 1, 0, 0]);
        assert_eq!(made.palette.colors().len(), 2);
    }

    #[test]
    fn from_pixels_checks_its_input() {
        let mut state = State::new();
        let input = [BLACK.as_slice(), &WHITE, &[0, 2]].concat();
        set_input(&mut state, &input);
        for (size, colors, code) in [
            ([2, 1], 2, Code::IndexOutOfPalette),
            ([3, 1], 2, Code::InvalidArgument),
            ([0, 1], 2, Code::InvalidArgument),
            ([1, 0], 2, Code::InvalidArgument),
            ([1, 1], 0, Code::InvalidPalette),
        ] {
            assert_eq!(
                state.canvas_from_pixels(size[0], size[1], colors),
                Err(code)
            );
        }
        for size in [[u32::MAX, u32::MAX], [u32::MAX, 1], [1 << 16, 1 << 16]] {
            assert!(state.canvas_from_pixels(size[0], size[1], 2).is_err());
        }
        assert!(state.canvas_from_pixels(1, 1, u32::MAX).is_err());
    }

    #[test]
    fn apply_returns_the_rectangle_of_the_batch() {
        let (mut state, canvas) = state_with_canvas(8, 6);

        assert_eq!(
            apply(&mut state, canvas, &[2, 1, 1, 5, 3, 1, 4, 4, 0]),
            Ok(1)
        );

        assert_eq!(output_words(&state), [2, 1, 4, 4]);
        let target = state.canvas(canvas).unwrap();
        assert_eq!((target.get(2, 1), target.get(5, 3)), (Ok(1), Ok(1)));
        assert_eq!(apply(&mut state, canvas, &[]), Ok(0));
    }

    #[test]
    fn an_invalid_change_rejects_the_whole_batch() {
        let (mut state, canvas) = state_with_canvas(4, 4);

        assert_eq!(
            apply(&mut state, canvas, &[0, 0, 1, 4, 0, 1]),
            Err(Code::OutOfBounds)
        );
        assert_eq!(
            apply(&mut state, canvas, &[0, 0, 1, 1, 1, 2]),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(state.canvas(canvas).unwrap().get(0, 0), Ok(0));
        assert_eq!(state.canvas_apply(canvas, 100), Err(Code::InvalidArgument));
    }

    #[test]
    fn rgba_covers_the_rectangle_row_by_row() {
        let (mut state, canvas) = state_with_canvas(3, 2);
        apply(&mut state, canvas, &[1, 0, 1, 2, 1, 1]).unwrap();

        assert_eq!(state.canvas_rgba(canvas, [1, 0, 2, 2]), Ok(16));
        assert_eq!(state.output, [WHITE, BLACK, BLACK, WHITE].concat());
        assert_eq!(
            state.canvas_rgba(canvas, [2, 0, 2, 1]),
            Err(Code::OutOfBounds)
        );
        assert_eq!(
            state.canvas_rgba(canvas, [0, 0, 0, 1]),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_rgba(canvas, [u32::MAX, 0, 2, 1]),
            Err(Code::OutOfBounds)
        );
    }

    #[test]
    fn png_round_trip() {
        let (mut state, canvas) = state_with_canvas(5, 3);
        apply(&mut state, canvas, &[4, 2, 1]).unwrap();
        let len = state.canvas_encode_png(canvas).unwrap();
        let png = state.output.clone();

        state.input(len as u32).unwrap();
        state.input.copy_from_slice(&png);
        let copy = state.canvas_decode_png(len as u32).unwrap();

        assert_eq!(
            state.canvas(copy).unwrap().pixels,
            state.canvas(canvas).unwrap().pixels
        );
        assert_eq!(state.canvas_palette(copy), Ok(8));
        assert_eq!(state.output, [BLACK, WHITE].concat());

        state.input(4).unwrap();
        assert_eq!(state.canvas_decode_png(4), Err(Code::InvalidPng));
        assert_eq!(state.decode_png(4), Err(Code::InvalidPng));
        assert_eq!(state.canvas_decode_png(5), Err(Code::InvalidArgument));
    }

    #[test]
    fn png_errors_have_codes() {
        use octobit_core::BufferError;

        let size = (8193, 8192);
        let memory = BufferError::TooLarge {
            width: size.0,
            height: size.1,
        };
        assert_eq!(Code::from(PngError::Buffer(memory)), Code::OutOfMemory);
        let large = PngError::TooLarge {
            width: size.0,
            height: size.1,
        };
        assert_eq!(Code::from(large), Code::InvalidPng);
        assert_eq!(Code::from(PngError::NotIndexed), Code::InvalidPng);

        let (mut state, canvas) = state_with_canvas(size.0, size.1);
        assert_eq!(state.canvas_encode_png(canvas), Err(Code::InvalidArgument));
    }

    #[test]
    fn template_maps_an_image_to_the_canvas_palette() {
        let (mut state, canvas) = state_with_canvas(1, 1);
        // A 4x2 image: dark on the left half, light on the right half.
        let dark = [30, 30, 30, 255];
        let light = [220, 220, 220, 255];
        let image = [dark, dark, light, light, dark, dark, light, light].concat();
        state.input(32).unwrap();
        state.input.copy_from_slice(&image);

        let template = state.canvas_template(canvas, [4, 2], [2, 1], 0).unwrap();

        let target = state.canvas(template).unwrap();
        assert_eq!((target.width(), target.height()), (2, 1));
        assert_eq!((target.get(0, 0), target.get(1, 0)), (Ok(0), Ok(1)));
        // The input is used up.
        assert_eq!(
            state.canvas_template(canvas, [4, 2], [2, 1], 0),
            Err(Code::InvalidArgument)
        );
        state.input(32).unwrap();
        assert_eq!(
            state.canvas_template(canvas, [4, 2], [2, 1], 3),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_template(canvas, [4, 2], [8, 1], 0),
            Err(Code::InvalidArgument)
        );
    }

    #[test]
    fn freed_canvases_are_gone() {
        let (mut state, canvas) = state_with_canvas(2, 2);
        assert_eq!(state.free(canvas), Ok(0));
        assert_eq!(state.free(canvas), Err(Code::InvalidHandle));
        assert_eq!(
            state.canvas_rgba(canvas, [0, 0, 1, 1]),
            Err(Code::InvalidHandle)
        );
        assert!(state.canvas_pixels(canvas).is_err());
    }

    #[test]
    fn bad_palettes_and_sizes_are_errors() {
        let mut state = State::new();
        state.input(4).unwrap();
        assert_eq!(state.canvas_new(2, 2, 0), Err(Code::InvalidPalette));
        assert_eq!(state.canvas_new(2, 2, 2), Err(Code::InvalidArgument));
        assert_eq!(state.canvas_new(0, 2, 1), Err(Code::InvalidArgument));
        assert_eq!(state.canvas_new(2, 2, u32::MAX), Err(Code::InvalidArgument));
    }

    fn set_input(state: &mut State, bytes: &[u8]) {
        state.input(bytes.len() as u32).unwrap();
        state.input.copy_from_slice(bytes);
    }

    #[test]
    fn masks_match_the_engine() {
        let mut state = State::new();
        for (code, shape) in [Shape::Full, Shape::Square, Shape::Circle, Shape::Triangle]
            .into_iter()
            .enumerate()
        {
            assert_eq!(state.mask(7, 5, code as u32), Ok(35));
            assert_eq!(state.output, Mask::new(7, 5, shape).unwrap().as_bytes());
        }
        assert_eq!(state.mask(7, 5, 4), Err(Code::InvalidArgument));
        assert_eq!(state.mask(0, 5, 0), Err(Code::InvalidArgument));
        assert_eq!(state.mask(u32::MAX, u32::MAX, 0), Err(Code::OutOfMemory));
    }

    #[test]
    fn mask_from_alpha_uses_up_the_input() {
        let mut state = State::new();
        set_input(
            &mut state,
            &[[0, 0, 0, 127], [9, 9, 9, 128], WHITE].concat(),
        );

        assert_eq!(state.mask_from_alpha(3, 1), Ok(3));
        assert_eq!(state.output, [0, 1, 1]);
        assert_eq!(state.mask_from_alpha(3, 1), Err(Code::InvalidArgument));
    }

    #[test]
    fn palette_files_round_trip() {
        let mut state = State::new();
        set_input(&mut state, b"GIMP Palette\n#\n0 0 0\n255 255 255 white\n");
        assert_eq!(state.palette_read(state.input.len() as u32), Ok(8));
        assert_eq!(state.output, [BLACK, WHITE].concat());

        let colors = [BLACK, WHITE].concat();
        set_input(&mut state, &colors);
        let len = state.palette_write(0, 2, 0).unwrap();
        assert_eq!(&state.output[..len as usize], b"000000\nffffff\n");
        assert_eq!(state.palette_write(2, 2, 0), Ok(39));
        assert!(state.output.starts_with(b"JASC-PAL\r\n"));

        set_input(
            &mut state,
            &[colors.as_slice(), "Zw\u{f6}lf".as_bytes()].concat(),
        );
        let len = state.palette_write(1, 2, 6).unwrap() as usize;
        let text = std::str::from_utf8(&state.output[..len]).unwrap();
        assert!(
            text.starts_with("GIMP Palette\nName: Zw\u{f6}lf\n"),
            "{text}"
        );
        assert_eq!(state.palette_write(1, 2, 7), Err(Code::InvalidArgument));
        assert_eq!(state.palette_write(3, 2, 0), Err(Code::InvalidArgument));
        assert_eq!(state.palette_write(0, 0, 0), Err(Code::InvalidPalette));
    }

    #[test]
    fn palette_file_errors_carry_a_message() {
        let mut state = State::new();
        set_input(&mut state, b"000000\nnot a color\n");
        assert_eq!(state.palette_read(18), Err(Code::InvalidPaletteFile));
        let message = String::from_utf8(state.output.clone()).unwrap();
        assert!(message.starts_with("HEX line 2 is not valid"), "{message}");

        set_input(&mut state, &[0, 0, 0, 128]);
        assert_eq!(state.palette_write(2, 1, 0), Err(Code::InvalidPaletteFile));
        assert!(state.output.starts_with(b"palette color 0 is not opaque"));

        set_input(&mut state, &[0xff, 0xfe]);
        assert_eq!(state.palette_read(2), Err(Code::InvalidArgument));
        assert_eq!(state.palette_read(3), Err(Code::InvalidArgument));
    }

    #[test]
    fn progress_lists_the_remaining_changes() {
        let (mut state, canvas) = state_with_canvas(4, 3);
        set_input(&mut state, &[BLACK, WHITE].concat());
        let template = state.canvas_new(2, 2, 2).unwrap();
        // The template is all 1 except its top left pixel, which is skipped.
        apply(&mut state, template, &[1, 0, 1, 0, 1, 1, 1, 1, 1]).unwrap();
        apply(&mut state, canvas, &[3, 1, 1]).unwrap();

        assert_eq!(
            state.canvas_progress(canvas, template, [2, 1], 0),
            Ok(2 + 6)
        );
        assert_eq!(state.word_output, [1, 3, 2, 2, 1, 3, 2, 1]);
        // Without the skip, the top left pixel counts and matches index 0.
        assert_eq!(
            state.canvas_progress(canvas, template, [2, 1], 256),
            Ok(2 + 6)
        );
        assert_eq!(state.word_output[..2], [2, 4]);
        // Outside the canvas nothing counts.
        assert_eq!(state.canvas_progress(canvas, template, [9, 9], 256), Ok(2));
        assert_eq!(state.word_output, [0, 0]);
        assert_eq!(
            state.canvas_progress(canvas, template, [0, 0], 257),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_progress(canvas, -1, [0, 0], 256),
            Err(Code::InvalidHandle)
        );
    }

    #[test]
    fn damage_compares_with_a_snapshot() {
        let (mut state, canvas) = state_with_canvas(3, 1);
        set_input(&mut state, &[BLACK, WHITE].concat());
        let template = state.canvas_new(2, 1, 2).unwrap();
        apply(&mut state, template, &[0, 0, 1, 1, 0, 1]).unwrap();
        apply(&mut state, canvas, &[1, 0, 1, 2, 0, 1]).unwrap();
        let before = state.canvas(canvas).unwrap().pixels.pixels().to_vec();
        apply(&mut state, canvas, &[2, 0, 0]).unwrap();

        set_input(&mut state, &before);
        assert_eq!(state.canvas_damage(canvas, template, [1, 0], 256), Ok(3));
        assert_eq!(state.word_output, [2, 0, 1]);
        for wrong in [&before[..2], &[0; 4][..]] {
            set_input(&mut state, wrong);
            assert_eq!(
                state.canvas_damage(canvas, template, [1, 0], 256),
                Err(Code::InvalidArgument)
            );
        }
    }

    #[test]
    fn lines_are_x_y_pairs() {
        let mut state = State::new();
        assert_eq!(state.line([4, 2, 0, 0]), Ok(10));
        assert_eq!(state.word_output, [4, 2, 3, 1, 2, 1, 1, 0, 0, 0]);
        assert_eq!(state.line([5, 5, 5, 5]), Ok(2));
        assert_eq!(state.line([0, 0, -1, 0]), Ok(4));
        assert_eq!(state.word_output, [0, 0, u32::MAX, 0]);
        assert_eq!(
            state.line([i32::MIN, 0, i32::MAX, 0]),
            Err(Code::OutOfMemory)
        );
        // 2^30 pixels are 2^31 words, one more than fits in i32.
        assert_eq!(state.line([0, 0, (1 << 30) - 1, 0]), Err(Code::OutOfMemory));
    }

    fn set_words(state: &mut State, words: &[u32]) {
        state.words(words.len() as u32).unwrap();
        state.words.copy_from_slice(words);
    }

    const RED: [u8; 4] = [255, 0, 77, 255];

    fn state_with_colors(width: u32, height: u32, colors: &[[u8; 4]]) -> (State, i32) {
        let mut state = State::new();
        set_input(&mut state, &colors.concat());
        let canvas = state
            .canvas_new(width, height, colors.len() as u32)
            .unwrap();
        (state, canvas)
    }

    fn pixels(state: &State, canvas: i32) -> Vec<u8> {
        state.canvas(canvas).unwrap().pixels.pixels().to_vec()
    }

    #[test]
    fn outline_makes_a_new_canvas() {
        let (mut state, canvas) = state_with_colors(3, 3, &[BLACK, WHITE, RED]);
        apply(&mut state, canvas, &[1, 1, 1]).unwrap();

        let outside = state.canvas_outline(canvas, [2, 0], 0, 0).unwrap();
        assert_eq!(pixels(&state, outside), [0, 2, 0, 2, 1, 2, 0, 2, 0]);
        let eight = state.canvas_outline(canvas, [2, 0], 0, 1).unwrap();
        assert_eq!(pixels(&state, eight), [2, 2, 2, 2, 1, 2, 2, 2, 2]);
        let inside = state.canvas_outline(canvas, [2, 0], 1, 0).unwrap();
        assert_eq!(pixels(&state, inside), [0, 0, 0, 0, 2, 0, 0, 0, 0]);
        // The source stays as it was.
        assert_eq!(pixels(&state, canvas), [0, 0, 0, 0, 1, 0, 0, 0, 0]);

        assert_eq!(
            state.canvas_outline(canvas, [3, 0], 0, 0),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(
            state.canvas_outline(canvas, [2, 256], 0, 0),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(
            state.canvas_outline(canvas, [2, 0], 2, 0),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_outline(canvas, [2, 0], 0, 2),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_outline(-1, [2, 0], 0, 0),
            Err(Code::InvalidHandle)
        );
    }

    #[test]
    fn set_palette_remaps_all_or_nothing() {
        let (mut state, canvas) = state_with_colors(3, 1, &[BLACK, WHITE, RED]);
        apply(&mut state, canvas, &[1, 0, 1, 2, 0, 2]).unwrap();

        // Two colors and a table that moves 2 to 1: index 1 is out of the palette.
        set_input(&mut state, &[[BLACK, RED].concat(), vec![0, 9, 1]].concat());
        assert_eq!(
            state.canvas_set_palette(canvas, 2, 3),
            Err(Code::IndexOutOfPalette)
        );
        // A table shorter than the old palette.
        set_input(&mut state, &[[BLACK, RED].concat(), vec![0, 0]].concat());
        assert_eq!(
            state.canvas_set_palette(canvas, 2, 2),
            Err(Code::InvalidArgument)
        );
        // Without a table, index 2 is outside two colors.
        set_input(&mut state, &[BLACK, RED].concat());
        assert_eq!(
            state.canvas_set_palette(canvas, 2, 0),
            Err(Code::IndexOutOfPalette)
        );
        assert_eq!(pixels(&state, canvas), [0, 1, 2]);
        assert_eq!(state.canvas_palette(canvas), Ok(12));

        set_input(&mut state, &[[BLACK, RED].concat(), vec![0, 0, 1]].concat());
        assert_eq!(state.canvas_set_palette(canvas, 2, 3), Ok(0));
        assert_eq!(pixels(&state, canvas), [0, 0, 1]);
        assert_eq!(state.canvas_palette(canvas), Ok(8));
        assert_eq!(state.output, [BLACK, RED].concat());

        // Without a table the indices stay.
        set_input(&mut state, &[WHITE, BLACK].concat());
        assert_eq!(state.canvas_set_palette(canvas, 2, 0), Ok(0));
        assert_eq!(pixels(&state, canvas), [0, 0, 1]);
        set_input(&mut state, &[WHITE, BLACK].concat());
        assert_eq!(
            state.canvas_set_palette(canvas, 2, 1),
            Err(Code::InvalidArgument)
        );
        assert_eq!(
            state.canvas_set_palette(canvas, 0, 0),
            Err(Code::InvalidPalette)
        );
    }

    #[test]
    fn generate_palette_matches_the_engine() {
        let mut state = State::new();
        let image = [RED, RED, WHITE, [9, 9, 9, 0]].concat();
        set_input(&mut state, &image);
        assert_eq!(state.generate_palette(2, 2, 8), Ok(12));
        assert_eq!(state.output, [[0, 0, 0, 0], RED, WHITE].concat());

        let expected =
            generate_palette(&RgbaBuffer::from_bytes(2, 2, image.clone()).unwrap(), 2).unwrap();
        set_input(&mut state, &image);
        assert_eq!(state.generate_palette(2, 2, 2), Ok(8));
        let mut colors = Vec::new();
        put_palette(&mut colors, &expected).unwrap();
        assert_eq!(state.output, colors);

        for colors in [0, 257] {
            set_input(&mut state, &image);
            assert_eq!(
                state.generate_palette(2, 2, colors),
                Err(Code::InvalidArgument)
            );
        }
        set_input(&mut state, &image);
        assert_eq!(state.generate_palette(3, 2, 4), Err(Code::InvalidArgument));
    }

    #[test]
    fn canvas_rules_and_fixes() {
        let (mut state, canvas) = state_with_colors(4, 3, &[BLACK, WHITE, RED]);
        apply(&mut state, canvas, &[1, 1, 1, 3, 2, 1]).unwrap();

        assert_eq!(state.canvas_lint(canvas, 0), Ok(4));
        assert_eq!(state.word_output, [1, 1, 3, 2]);
        assert_eq!(state.canvas_lint(canvas, 2), Ok(0));
        assert_eq!(state.canvas_lint(canvas, 3), Ok(1));
        assert_eq!(state.word_output, [2]);
        for rule in [1, 4, 5, 6] {
            assert_eq!(state.canvas_lint(canvas, rule), Err(Code::InvalidArgument));
        }

        // (0, 0) is not an orphan, so only (3, 2) changes.
        set_words(&mut state, &[0, 0, 3, 2]);
        assert_eq!(state.canvas_fix(canvas, 0, 2), Ok(3));
        assert_eq!(state.word_output, [3, 2, 0]);
        set_words(&mut state, &[3, 2]);
        assert_eq!(state.canvas_fix(canvas, 2, 1), Ok(0));
        assert_eq!(state.canvas_fix(canvas, 0, 0), Ok(0));

        set_words(&mut state, &[4, 0]);
        assert_eq!(state.canvas_fix(canvas, 0, 1), Err(Code::OutOfBounds));
        assert_eq!(state.canvas_fix(canvas, 0, 2), Err(Code::InvalidArgument));
        assert_eq!(
            state.canvas_fix(canvas, 0, u32::MAX),
            Err(Code::InvalidArgument)
        );
        assert_eq!(state.canvas_fix(canvas, 3, 0), Err(Code::InvalidArgument));
        assert_eq!(state.canvas_fix(-1, 0, 0), Err(Code::InvalidHandle));
    }

    #[test]
    fn rgba_rules_and_fixes() {
        let mut state = State::new();
        let image = [BLACK, [255, 255, 255, 200], [1, 2, 3, 60], RED].concat();
        let rgba_input = |state: &mut State, colors: &[[u8; 4]]| {
            set_input(state, &[image.clone(), colors.concat()].concat());
        };

        rgba_input(&mut state, &[]);
        assert_eq!(state.rgba_lint([2, 2], 0, 5), Ok(4));
        assert_eq!(state.word_output, [1, 0, 0, 1]);
        rgba_input(&mut state, &[BLACK, WHITE]);
        assert_eq!(state.rgba_lint([2, 2], 2, 1), Ok(6));
        assert_eq!(state.word_output, [1, 0, 0, 1, 1, 1]);

        set_words(&mut state, &[1, 0, 0, 1, 0, 0]);
        rgba_input(&mut state, &[]);
        assert_eq!(state.rgba_fix([2, 2], 0, [5, 3]), Ok(12));
        assert_eq!(
            state.word_output,
            [1, 0, 255, 255, 255, 255, 0, 1, 1, 2, 3, 0]
        );
        set_words(&mut state, &[1, 1]);
        rgba_input(&mut state, &[BLACK, WHITE]);
        assert_eq!(state.rgba_fix([2, 2], 2, [1, 1]), Ok(6));
        assert_eq!(state.word_output, [1, 1, 255, 255, 255, 255]);

        set_words(&mut state, &[2, 0]);
        rgba_input(&mut state, &[]);
        assert_eq!(state.rgba_fix([2, 2], 0, [5, 1]), Err(Code::OutOfBounds));
        for rule in [0, 2, 3, 4, 6] {
            rgba_input(&mut state, &[BLACK]);
            assert_eq!(state.rgba_lint([2, 2], 1, rule), Err(Code::InvalidArgument));
        }
        rgba_input(&mut state, &[]);
        assert_eq!(state.rgba_lint([2, 2], 0, 1), Err(Code::InvalidPalette));
        rgba_input(&mut state, &[BLACK]);
        assert_eq!(state.rgba_lint([2, 2], 2, 1), Err(Code::InvalidArgument));
        rgba_input(&mut state, &[]);
        assert_eq!(state.rgba_lint([3, 2], 0, 5), Err(Code::InvalidArgument));
        assert_eq!(
            state.rgba_lint([u32::MAX, u32::MAX], 1, 1),
            Err(Code::InvalidArgument)
        );
    }

    /// Sizes whose byte length overflows `usize` on `wasm32` are errors, not panics.
    #[test]
    fn huge_images_are_rejected() {
        let mut state = State::new();
        for [width, height] in [[65536, 65536], [u32::MAX, u32::MAX], [u32::MAX, 1]] {
            for rule in [1, 5] {
                set_input(&mut state, &[BLACK, WHITE].concat());
                assert_eq!(
                    state.rgba_lint([width, height], 0, rule),
                    Err(Code::InvalidArgument)
                );
                set_words(&mut state, &[0, 0]);
                set_input(&mut state, &[BLACK, WHITE].concat());
                assert_eq!(
                    state.rgba_fix([width, height], 0, [rule, 1]),
                    Err(Code::InvalidArgument)
                );
            }
            set_input(&mut state, &[BLACK, WHITE].concat());
            assert_eq!(
                state.generate_palette(width, height, 4),
                Err(Code::InvalidArgument)
            );
            set_input(&mut state, &[BLACK, WHITE].concat());
            assert_eq!(
                state.mask_from_alpha(width, height),
                Err(Code::InvalidArgument)
            );
            let (mut state, canvas) = state_with_canvas(1, 1);
            set_input(&mut state, &[BLACK, WHITE].concat());
            assert_eq!(
                state.canvas_template(canvas, [width, height], [1, 1], 0),
                Err(Code::InvalidArgument)
            );
            assert_eq!(
                state.canvas_set_palette(canvas, width, height),
                Err(Code::InvalidArgument)
            );
            assert_eq!(
                state.palette_write(1, width, height),
                Err(Code::InvalidArgument)
            );
        }
    }

    #[test]
    fn palette_rules_and_fixes() {
        let mut state = State::new();
        let near_red = [254, 0, 77, 255];
        let colors = [BLACK, RED, WHITE, near_red].concat();

        set_input(&mut state, &colors);
        assert_eq!(state.near_duplicate_colors(4, 0.02), Ok(2));
        assert_eq!(state.word_output, [1, 3]);
        set_input(&mut state, &colors);
        assert_eq!(state.near_duplicate_colors(4, 0.0), Ok(0));
        // Exact duplicates stay pairs below the smallest positive f32.
        set_input(&mut state, &[BLACK, BLACK, WHITE].concat());
        for threshold in [1e-50, f64::from(f32::from_bits(1)) / 2.0, f64::MIN_POSITIVE] {
            assert_eq!(state.near_duplicate_colors(3, threshold), Ok(2));
            assert_eq!(state.word_output, [0, 1]);
        }
        assert_eq!(state.near_duplicate_colors(3, 0.0), Ok(0));
        for threshold in [f64::NAN, -0.5, -1e-50] {
            assert_eq!(
                state.near_duplicate_colors(4, threshold),
                Err(Code::InvalidArgument)
            );
        }

        // A pair in either order merges into the lower index.
        set_words(&mut state, &[3, 1]);
        set_input(&mut state, &colors);
        assert_eq!(state.palette_fix(4, 4, 1), Ok(256 + 12));
        // 3 merges into 1, and every later index moves down by one.
        let remap: Vec<u8> = (0..=255u8)
            .map(|old| match old {
                0..3 => old,
                3 => 1,
                _ => old - 1,
            })
            .collect();
        assert_eq!(state.output[..256], remap);
        assert_eq!(state.output[256..], [BLACK, RED, WHITE].concat());

        set_words(&mut state, &[0, 2]);
        set_input(&mut state, &colors);
        assert_eq!(state.palette_fix(4, 3, 2), Ok(256 + 8));
        assert_eq!(state.output[256..], [RED, near_red].concat());
        // Removed colors map to the nearest one left.
        assert_eq!(state.output[..4], [1, 0, 0, 1]);

        set_words(&mut state, &[4]);
        set_input(&mut state, &colors);
        assert_eq!(state.palette_fix(4, 3, 1), Err(Code::IndexOutOfPalette));
        set_words(&mut state, &[1, 256]);
        assert_eq!(state.palette_fix(4, 4, 1), Err(Code::IndexOutOfPalette));
        assert_eq!(state.palette_fix(4, 4, 2), Err(Code::InvalidArgument));
        assert_eq!(state.palette_fix(4, 0, 0), Err(Code::InvalidArgument));
        assert_eq!(state.palette_fix(0, 3, 0), Err(Code::InvalidPalette));
    }

    fn any_canvas() -> impl proptest::strategy::Strategy<Value = (u32, u32, Vec<u32>)> {
        use proptest::prelude::*;
        (1u32..10, 1u32..10).prop_flat_map(|(width, height)| {
            let len = (width * height) as usize;
            (
                Just(width),
                Just(height),
                proptest::collection::vec(0u32..4, len),
            )
        })
    }

    proptest::proptest! {
        /// Indices give the same canvas as one change per pixel.
        #[test]
        fn from_pixels_equals_apply((width, height, indices) in any_canvas()) {
            let palette = [BLACK, WHITE, RED, RED];
            let (mut state, canvas) = state_with_colors(width, height, &palette);
            let changes: Vec<u32> = (0..width * height)
                .zip(&indices)
                .flat_map(|(i, &index)| [i % width, i / width, index])
                .collect();
            apply(&mut state, canvas, &changes).unwrap();
            let bytes: Vec<u8> = indices.iter().map(|&index| index as u8).collect();
            set_input(&mut state, &[palette.as_flattened(), &bytes].concat());
            let copy = state.canvas_from_pixels(width, height, 4).unwrap();
            let (canvas, copy) = (state.canvas(canvas).unwrap(), state.canvas(copy).unwrap());
            proptest::prop_assert_eq!(&canvas.pixels, &copy.pixels);
            proptest::prop_assert_eq!(&canvas.palette, &copy.palette);
        }

        /// Every fix of a canvas rule and every palette fix leaves the canvas valid: the
        /// changes apply and the remapped pixels fit the new palette.
        #[test]
        fn fixes_always_apply((width, height, indices) in any_canvas()) {
            let (mut state, canvas) = state_with_colors(width, height, &[BLACK, WHITE, RED, RED]);
            let changes: Vec<u32> = (0..width * height)
                .zip(&indices)
                .flat_map(|(i, &index)| [i % width, i / width, index])
                .collect();
            apply(&mut state, canvas, &changes).unwrap();

            for rule in [0, 2] {
                let words = state.canvas_lint(canvas, rule).unwrap() as u32;
                let findings = state.word_output.clone();
                set_words(&mut state, &findings);
                let len = state.canvas_fix(canvas, rule, words / 2).unwrap();
                let fixes = state.word_output.clone();
                proptest::prop_assert_eq!(len as usize, fixes.len());
                proptest::prop_assert!(apply(&mut state, canvas, &fixes).is_ok());
            }

            let colors = [BLACK, WHITE, RED, RED].concat();
            set_input(&mut state, &colors);
            let pairs = state.near_duplicate_colors(4, 0.02).unwrap() as u32;
            let findings = state.word_output.clone();
            set_words(&mut state, &findings);
            set_input(&mut state, &colors);
            let len = state.palette_fix(4, 4, pairs / 2).unwrap() as usize;
            let output = state.output[..len].to_vec();
            set_input(&mut state, &[&output[256..], &output[..256]].concat());
            proptest::prop_assert_eq!(state.canvas_set_palette(canvas, (len as u32 - 256) / 4, 256), Ok(0));

            state.canvas_lint(canvas, 3).unwrap();
            let unused = state.word_output.clone();
            set_words(&mut state, &unused);
            state.canvas_palette(canvas).unwrap();
            let palette = state.output.clone();
            set_input(&mut state, &palette);
            let len = state.palette_fix(palette.len() as u32 / 4, 3, unused.len() as u32).unwrap() as usize;
            let output = state.output[..len].to_vec();
            set_input(&mut state, &[&output[256..], &output[..256]].concat());
            proptest::prop_assert_eq!(state.canvas_set_palette(canvas, (len as u32 - 256) / 4, 256), Ok(0));
            proptest::prop_assert_eq!(state.canvas_lint(canvas, 3), Ok(0));
        }
    }
}
