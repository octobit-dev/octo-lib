//! Animation data shared by documents and sprite sheets: [`Tag`]s and their [`Direction`].
//!
//! A tag names a range of frames, for example one animation of a character, as in Aseprite
//! and in the `.octo` format.

use crate::Rgba8;

/// The order in which an animation plays the frames of a [`Tag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Direction {
    /// From the first frame to the last.
    #[default]
    Forward,
    /// From the last frame to the first.
    Reverse,
    /// Forward, then back.
    PingPong,
    /// Backward, then forward again.
    PingPongReverse,
}

/// A named range of frames, for example one animation of a character.
///
/// More fields may come, as in the `.octo` format, so a tag is made with [`Tag::new`] and its
/// fields are set afterwards.
///
/// ```
/// use octobit_core::animation::{Direction, Tag};
///
/// let mut walk = Tag::new("walk", 0, 3);
/// walk.direction = Direction::PingPong;
///
/// assert_eq!((walk.repeat, walk.color.a), (0, 0));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Tag {
    /// The name, for example `walk`.
    pub name: String,
    /// Index of the first frame.
    pub from: u32,
    /// Index of the last frame, inclusive.
    pub to: u32,
    /// The order in which the frames play.
    pub direction: Direction,
    /// How many times the range plays. 0 means not set: an editor loops, an export plays it
    /// once. Ping-pong counts each direction as one play, as in Aseprite.
    pub repeat: u16,
    /// The color of the tag in an editor's timeline. Alpha 0 means no color, as in Aseprite
    /// and the `.octo` format.
    pub color: Rgba8,
}

impl Tag {
    /// Returns a tag over frames `from` to `to`, inclusive, played forward, with no repeat
    /// count and no color.
    pub fn new(name: impl Into<String>, from: u32, to: u32) -> Tag {
        Tag {
            name: name.into(),
            from,
            to,
            direction: Direction::Forward,
            repeat: 0,
            color: Rgba8::new(0, 0, 0, 0),
        }
    }
}
