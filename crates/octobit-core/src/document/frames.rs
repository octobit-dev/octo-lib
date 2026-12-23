//! Frames and the canvas size.

use super::{
    Change, Content, DEFAULT_DURATION, Document, DocumentError, MAX_DURATION, check_canvas_size,
    position,
};
use crate::history::Edit;
use crate::image::Area;

impl Document {
    /// Inserts a frame of 100 ms without cels at `index`, from 0 to the frame count.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] if `index` is greater than the frame count.
    pub fn add_frame(&mut self, index: usize) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        if index > self.frame_count() {
            return Err(self.frame_error(index));
        }
        Ok(self.record_one(Edit::InsertFrame {
            index,
            duration: DEFAULT_DURATION,
            cels: Vec::new(),
        }))
    }

    /// Removes a frame and its cels. Images that other frames still show stay.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] for a missing frame and
    /// [`DocumentError::LastFrame`] if it is the only one.
    pub fn remove_frame(&mut self, index: usize) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_frame(index)?;
        if self.frame_count() == 1 {
            return Err(DocumentError::LastFrame);
        }
        Ok(self.record_one(Edit::RemoveFrame { index }))
    }

    /// Moves a frame and its cels so it ends up at index `to`. Moving a frame among frames
    /// that are all alike, with the same duration and no cels, changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] if either frame does not exist.
    pub fn move_frame(&mut self, from: usize, to: usize) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_frame(from)?;
        self.check_frame(to)?;
        // Moving rotates the frames from `from` to `to` by one, which changes nothing only
        // if they are all equal.
        let range = from.min(to)..=from.max(to);
        let alike = |items: &[_]| items.windows(2).all(|pair| pair[0] == pair[1]);
        let durations = self.model.durations.get(range.clone()).unwrap_or_default();
        let cels_alike = self
            .model
            .layers
            .values()
            .all(|layer| match &layer.content {
                Content::Pixel(pixels) => alike(pixels.cels.get(range.clone()).unwrap_or_default()),
                Content::Group => true,
            });
        if durations.windows(2).all(|pair| pair[0] == pair[1]) && cels_alike {
            return Ok(Vec::new());
        }
        Ok(self.record_one(Edit::MoveFrame { from, to }))
    }

    /// Sets how long a frame shows, from 1 to 65535 milliseconds.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::FrameOutOfRange`] if the frame does not exist and
    /// [`DocumentError::InvalidDuration`] for 0 or more than 65535.
    pub fn set_frame_duration(
        &mut self,
        frame: usize,
        duration: u32,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        self.check_frame(frame)?;
        if !(1..=MAX_DURATION).contains(&duration) {
            return Err(DocumentError::InvalidDuration(duration));
        }
        if self.frame_duration(frame) == Some(duration) {
            return Ok(Vec::new());
        }
        Ok(self.record_one(Edit::Duration { frame, duration }))
    }

    /// Changes the canvas size. Every cel moves by (`offset_x`, `offset_y`). Pixels outside
    /// the new canvas are kept but not composited, so a later resize can bring them back.
    ///
    /// Images keep their size, so after a shrink an image may hold more pixels than a new
    /// one could grow to on the smaller canvas; the limit applies again when it grows.
    ///
    /// # Errors
    ///
    /// Returns [`DocumentError::CanvasSize`] if `width` or `height` is 0 or above 65535 or
    /// the canvas would have more than 64 Mi pixels, and
    /// [`DocumentError::PositionOutOfRange`] if a cel would move beyond `i32`.
    pub fn resize_canvas(
        &mut self,
        width: u32,
        height: u32,
        offset_x: i32,
        offset_y: i32,
    ) -> Result<Vec<Change>, DocumentError> {
        self.settle();
        check_canvas_size(width, height)?;
        let (dx, dy) = (i64::from(offset_x), i64::from(offset_y));
        for cel in self.model.cels() {
            position(Area::new(i64::from(cel.x), i64::from(cel.y), 1, 1).offset(dx, dy))?;
        }
        let moves = (dx, dy) != (0, 0) && self.model.cels().next().is_some();
        if (width, height) == (self.width(), self.height()) && !moves {
            return Ok(Vec::new());
        }
        Ok(self.record_one(Edit::Canvas {
            width,
            height,
            dx,
            dy,
        }))
    }
}
