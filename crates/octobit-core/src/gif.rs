//! GIF files. Requires the `gif` feature, which is on by default.
//!
//! [`AnimationEncoder`] writes an animated GIF frame by frame, for example a timelapse of
//! canvas snapshots. With an opaque palette, every frame after the first stores only one
//! rectangle around all pixels that changed. Frames whose changes are close together are small.
//! A few changes far apart store almost the whole canvas: 240 frames of 1000x1000 with 100
//! changes each took 0.5 MB with the changes in a 64x64 area and 20 MB with them anywhere.

use std::borrow::Cow;
use std::fmt;
use std::io::Write;

use ::gif::{DisposalMethod, Encoder, Frame, Repeat};

use crate::{BufferError, IndexedBuffer, Palette, Rect};

/// Largest width and height of a GIF, in pixels.
pub const MAX_SIZE: u32 = u16::MAX as u32;

/// Errors from writing GIF files.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GifError {
    /// The width or the height is larger than [`MAX_SIZE`].
    TooLarge {
        /// Requested width.
        width: u32,
        /// Requested height.
        height: u32,
    },
    /// The palette has a semi-transparent color, which GIF cannot store.
    SemiTransparent {
        /// Index of the color in the palette.
        index: u8,
    },
    /// A pixel holds an index that the palette does not have.
    IndexOutOfPalette {
        /// Column of the pixel.
        x: u32,
        /// Row of the pixel.
        y: u32,
        /// The index stored in the pixel.
        index: u8,
    },
    /// The size is zero, or a frame does not have the size of the animation.
    Buffer(BufferError),
    /// The GIF encoder failed, for example because the writer failed. Holds its message.
    Codec(String),
}

impl fmt::Display for GifError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { width, height } => write!(
                f,
                "a {width}x{height} GIF is larger than {MAX_SIZE}x{MAX_SIZE}"
            ),
            Self::SemiTransparent { index } => write!(
                f,
                "palette color {index} is semi-transparent, which GIF cannot store"
            ),
            Self::IndexOutOfPalette { x, y, index } => {
                write!(f, "pixel ({x}, {y}) has index {index}, outside the palette")
            }
            Self::Buffer(error) => write!(f, "invalid GIF frame: {error}"),
            Self::Codec(message) => write!(f, "GIF codec error: {message}"),
        }
    }
}

impl std::error::Error for GifError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Buffer(error) => Some(error),
            _ => None,
        }
    }
}

impl From<BufferError> for GifError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error)
    }
}

fn codec(error: impl fmt::Display) -> GifError {
    GifError::Codec(error.to_string())
}

/// Writes an animated GIF that loops forever, one frame at a time.
///
/// All frames share one size and one palette. Fully transparent palette colors become the
/// GIF transparent color. With an opaque palette, the first frame is stored whole and every
/// later frame stores only the rectangle that changed since the frame before it. With a
/// transparent color in the palette, every frame is stored whole, because a transparent
/// pixel in a partial frame would show the frame before it.
///
/// ```
/// use octobit_core::gif::AnimationEncoder;
/// use octobit_core::{IndexedBuffer, Palette, Rgba8};
///
/// let palette = Palette::new(vec![Rgba8::opaque(255, 255, 255), Rgba8::opaque(0, 0, 0)])?;
/// let mut canvas = IndexedBuffer::new(16, 16, 0)?;
///
/// let mut encoder = AnimationEncoder::new(Vec::new(), 16, 16, &palette)?;
/// encoder.add_frame(&canvas, 10)?;
/// canvas.set(3, 4, 1)?;
/// encoder.add_frame(&canvas, 10)?;
/// let gif: Vec<u8> = encoder.finish()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub struct AnimationEncoder<W: Write> {
    encoder: Encoder<W>,
    width: u32,
    height: u32,
    /// GIF index for every palette index, `None` past the end of the palette.
    gif_index: [Option<u8>; 256],
    transparent: Option<u8>,
    previous: Option<IndexedBuffer>,
}

impl<W: Write> AnimationEncoder<W> {
    /// Starts an animation of `width` x `height` pixels in `palette` and writes the GIF
    /// header to `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`GifError::Buffer`] if `width` or `height` is zero, [`GifError::TooLarge`]
    /// if either is larger than [`MAX_SIZE`], [`GifError::SemiTransparent`] for a palette
    /// color whose alpha is neither 0 nor 255 and [`GifError::Codec`] if writing fails.
    pub fn new(writer: W, width: u32, height: u32, palette: &Palette) -> Result<Self, GifError> {
        if width == 0 || height == 0 {
            return Err(BufferError::ZeroSize.into());
        }
        let (Ok(gif_width), Ok(gif_height)) = (u16::try_from(width), u16::try_from(height)) else {
            return Err(GifError::TooLarge { width, height });
        };

        let mut gif_index = [None; 256];
        let mut transparent = None;
        for (index, color) in (0u8..=255).zip(palette.colors()) {
            gif_index[usize::from(index)] = match color.a {
                255 => Some(index),
                0 => Some(*transparent.get_or_insert(index)),
                _ => return Err(GifError::SemiTransparent { index }),
            };
        }

        let rgb: Vec<u8> = palette
            .colors()
            .iter()
            .flat_map(|c| [c.r, c.g, c.b])
            .collect();
        let mut encoder = Encoder::new(writer, gif_width, gif_height, &rgb).map_err(codec)?;
        encoder.set_repeat(Repeat::Infinite).map_err(codec)?;

        Ok(Self {
            encoder,
            width,
            height,
            gif_index,
            transparent,
            previous: None,
        })
    }

    /// Adds a frame shown for `delay` hundredths of a second.
    ///
    /// Browsers show frames with a delay below 2 as if it were 10.
    ///
    /// # Errors
    ///
    /// Returns [`GifError::Buffer`] if the frame does not have the size of the animation,
    /// [`GifError::IndexOutOfPalette`] for a pixel outside the palette and
    /// [`GifError::Codec`] if writing fails. Nothing is written on a size or index error.
    pub fn add_frame(&mut self, frame: &IndexedBuffer, delay: u16) -> Result<(), GifError> {
        if (frame.width(), frame.height()) != (self.width, self.height) {
            return Err(BufferError::SizeMismatch.into());
        }

        let whole = Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        let rect = match (&self.previous, self.transparent) {
            // A frame without changes still needs a pixel to carry its delay.
            (Some(previous), None) => previous.changed_rect(frame)?.unwrap_or(Rect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }),
            _ => whole,
        };
        let dispose = match self.transparent {
            Some(_) => DisposalMethod::Background,
            None => DisposalMethod::Keep,
        };

        let pixels = self.gif_pixels(frame, rect)?;
        // `new` checked that the size fits in `u16`, and `rect` lies inside it.
        let gif_frame = Frame {
            delay,
            dispose,
            transparent: self.transparent,
            left: rect.x as u16,
            top: rect.y as u16,
            width: rect.width as u16,
            height: rect.height as u16,
            buffer: Cow::Owned(pixels),
            ..Frame::default()
        };
        self.encoder.write_frame(&gif_frame).map_err(codec)?;
        self.previous = Some(frame.clone());
        Ok(())
    }

    /// Writes the end of the GIF and returns the writer.
    ///
    /// Dropping the encoder without calling `finish` writes the end too, but ignores errors.
    ///
    /// # Errors
    ///
    /// Returns [`GifError::Codec`] if writing fails.
    pub fn finish(self) -> Result<W, GifError> {
        self.encoder.into_inner().map_err(codec)
    }

    /// Returns the GIF indices of the pixels inside `rect`, row by row.
    fn gif_pixels(&self, frame: &IndexedBuffer, rect: Rect) -> Result<Vec<u8>, GifError> {
        let width = self.width as usize;
        let (left, right) = (rect.x as usize, (rect.x + rect.width) as usize);
        let mut pixels = Vec::with_capacity(rect.width as usize * rect.height as usize);
        let rows = frame.pixels().chunks_exact(width).skip(rect.y as usize);
        for (row, y) in rows.zip(rect.y..rect.y + rect.height) {
            for (&index, x) in row[left..right].iter().zip(rect.x..) {
                let gif_index = self.gif_index[usize::from(index)]
                    .ok_or(GifError::IndexOutOfPalette { x, y, index })?;
                pixels.push(gif_index);
            }
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use ::gif::{ColorOutput, DecodeOptions};
    use proptest::collection::vec;
    use proptest::prelude::*;

    use super::*;
    use crate::Rgba8;

    fn opaque_palette() -> Palette {
        Palette::new(vec![
            Rgba8::opaque(255, 255, 255),
            Rgba8::opaque(0, 0, 0),
            Rgba8::opaque(255, 0, 0),
        ])
        .unwrap()
    }

    fn encode(frames: &[IndexedBuffer], palette: &Palette) -> Result<Vec<u8>, GifError> {
        let (width, height) = (frames[0].width(), frames[0].height());
        let mut encoder = AnimationEncoder::new(Vec::new(), width, height, palette)?;
        for (frame, delay) in frames.iter().zip(1..) {
            encoder.add_frame(frame, delay)?;
        }
        encoder.finish()
    }

    /// A frame as stored in the file: its rectangle, delay and GIF indices.
    struct StoredFrame {
        rect: Rect,
        delay: u16,
        dispose: DisposalMethod,
        transparent: Option<u8>,
        pixels: Vec<u8>,
    }

    fn decode(gif: &[u8]) -> (u32, u32, Repeat, Vec<StoredFrame>) {
        let mut options = DecodeOptions::new();
        options.set_color_output(ColorOutput::Indexed);
        let mut decoder = options.read_info(gif).unwrap();
        let (width, height) = (decoder.width().into(), decoder.height().into());
        let repeat = decoder.repeat();
        let mut frames = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            frames.push(StoredFrame {
                rect: Rect {
                    x: frame.left.into(),
                    y: frame.top.into(),
                    width: frame.width.into(),
                    height: frame.height.into(),
                },
                delay: frame.delay,
                dispose: frame.dispose,
                transparent: frame.transparent,
                pixels: frame.buffer.to_vec(),
            });
        }
        (width, height, repeat, frames)
    }

    /// Composes the stored frames the way a viewer shows them. `None` is a transparent pixel.
    fn shown_frames(width: u32, height: u32, frames: &[StoredFrame]) -> Vec<Vec<Option<u8>>> {
        let width = width as usize;
        let mut screen = vec![None; width * height as usize];
        let mut shown = Vec::new();
        let mut clear: Option<Rect> = None;
        for frame in frames {
            if let Some(r) = clear.take() {
                for y in r.y..r.y + r.height {
                    for x in r.x..r.x + r.width {
                        screen[y as usize * width + x as usize] = None;
                    }
                }
            }
            let r = frame.rect;
            for (i, &index) in frame.pixels.iter().enumerate() {
                let x = r.x as usize + i % r.width as usize;
                let y = r.y as usize + i / r.width as usize;
                if Some(index) != frame.transparent {
                    screen[y * width + x] = Some(index);
                }
            }
            if frame.dispose == DisposalMethod::Background {
                clear = Some(r);
            }
            shown.push(screen.clone());
        }
        shown
    }

    #[test]
    fn stores_only_the_changed_rectangle_after_the_first_frame() {
        let first = IndexedBuffer::new(6, 5, 0).unwrap();
        let mut second = first.clone();
        second.set(2, 1, 1).unwrap();
        second.set(4, 3, 2).unwrap();

        let gif = encode(&[first, second.clone(), second], &opaque_palette()).unwrap();
        let (width, height, repeat, frames) = decode(&gif);

        assert_eq!((width, height), (6, 5));
        assert_eq!(repeat, Repeat::Infinite);
        let rects: Vec<Rect> = frames.iter().map(|f| f.rect).collect();
        assert_eq!(
            rects,
            vec![
                Rect {
                    x: 0,
                    y: 0,
                    width: 6,
                    height: 5
                },
                Rect {
                    x: 2,
                    y: 1,
                    width: 3,
                    height: 3
                },
                Rect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1
                },
            ]
        );
        let delays: Vec<u16> = frames.iter().map(|f| f.delay).collect();
        assert_eq!(delays, vec![1, 2, 3]);
    }

    #[test]
    fn stores_every_frame_whole_with_a_transparent_color() {
        let palette = Palette::new(vec![Rgba8::TRANSPARENT, Rgba8::opaque(0, 0, 0)]).unwrap();
        let first = IndexedBuffer::new(4, 4, 1).unwrap();
        let mut second = first.clone();
        second.set(1, 1, 0).unwrap();

        let gif = encode(&[first, second], &palette).unwrap();
        let (_, _, _, frames) = decode(&gif);

        for frame in &frames {
            assert_eq!(frame.rect.width * frame.rect.height, 16);
            assert_eq!(frame.dispose, DisposalMethod::Background);
            assert_eq!(frame.transparent, Some(0));
        }
    }

    #[test]
    fn maps_every_transparent_color_to_one_gif_index() {
        let palette = Palette::new(vec![
            Rgba8::opaque(0, 0, 0),
            Rgba8::TRANSPARENT,
            Rgba8::new(255, 0, 0, 0),
        ])
        .unwrap();
        let frame = IndexedBuffer::from_pixels(3, 1, vec![0, 1, 2]).unwrap();

        let gif = encode(&[frame], &palette).unwrap();
        let (_, _, _, frames) = decode(&gif);

        assert_eq!(frames[0].pixels, vec![0, 1, 1]);
        assert_eq!(frames[0].transparent, Some(1));
    }

    #[test]
    fn rejects_semi_transparent_palette_colors() {
        let palette = Palette::new(vec![Rgba8::opaque(0, 0, 0), Rgba8::new(0, 0, 0, 128)]).unwrap();

        assert_eq!(
            AnimationEncoder::new(Vec::new(), 2, 2, &palette).err(),
            Some(GifError::SemiTransparent { index: 1 })
        );
    }

    #[test]
    fn rejects_sizes_that_gif_cannot_store() {
        let palette = opaque_palette();

        assert_eq!(
            AnimationEncoder::new(Vec::new(), 0, 2, &palette).err(),
            Some(GifError::Buffer(BufferError::ZeroSize))
        );
        assert_eq!(
            AnimationEncoder::new(Vec::new(), MAX_SIZE + 1, 2, &palette).err(),
            Some(GifError::TooLarge {
                width: MAX_SIZE + 1,
                height: 2
            })
        );
    }

    #[test]
    fn rejects_frames_of_another_size() {
        let mut encoder = AnimationEncoder::new(Vec::new(), 4, 4, &opaque_palette()).unwrap();
        let frame = IndexedBuffer::new(4, 3, 0).unwrap();

        assert_eq!(
            encoder.add_frame(&frame, 10),
            Err(GifError::Buffer(BufferError::SizeMismatch))
        );
    }

    #[test]
    fn rejects_indices_outside_the_palette() {
        let mut encoder = AnimationEncoder::new(Vec::new(), 3, 2, &opaque_palette()).unwrap();
        let mut frame = IndexedBuffer::new(3, 2, 0).unwrap();
        frame.set(2, 1, 7).unwrap();

        assert_eq!(
            encoder.add_frame(&frame, 10),
            Err(GifError::IndexOutOfPalette {
                x: 2,
                y: 1,
                index: 7
            })
        );
    }

    fn animations() -> impl Strategy<Value = (Palette, Vec<IndexedBuffer>)> {
        let palette = vec(any::<bool>(), 1..6).prop_map(|transparent| {
            let colors = (0u8..)
                .zip(transparent)
                .map(|(i, t)| Rgba8::new(i, 0, 0, if t { 0 } else { 255 }))
                .collect();
            Palette::new(colors).unwrap()
        });
        (palette, 1u32..8, 1u32..8).prop_flat_map(|(palette, width, height)| {
            let len = palette.colors().len() as u8;
            let frame = vec(0..len, (width * height) as usize)
                .prop_map(move |pixels| IndexedBuffer::from_pixels(width, height, pixels).unwrap());
            (Just(palette), vec(frame, 1..5))
        })
    }

    proptest! {
        #[test]
        fn viewers_show_every_frame_as_added((palette, frames) in animations()) {
            let gif = encode(&frames, &palette).unwrap();
            let (width, height, _, stored) = decode(&gif);

            let shown = shown_frames(width, height, &stored);
            prop_assert_eq!(shown.len(), frames.len());
            for (screen, frame) in shown.iter().zip(&frames) {
                let expected: Vec<Option<u8>> = frame
                    .pixels()
                    .iter()
                    .map(|&i| (palette.get(i).unwrap().a == 255).then_some(i))
                    .collect();
                prop_assert_eq!(screen, &expected);
            }
        }
    }
}
