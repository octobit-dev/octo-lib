//! Tests that build edits by hand: every edit, those that do not fit, and what an entry
//! looks like in a segment. `tests/octo_history.rs` tests logs through the public API.

use proptest::prelude::*;

use super::super::{MAX_NAME, MAX_STRINGS};
use super::collect::{PIXELS_JOINED, collect};
use super::entry::{Edit, Op};
use super::replay::{ACT_SIZE, Added, IMAGES_COUNTED, PackedNames};
use super::*;
use crate::document::{CelData, FrameKeys, Last, Props};
use crate::memory::failing;
use crate::octo::OctoFile;
use crate::{
    BlendMode, Flip, Image, ImageId, IndexedBuffer, LayerId, Palette, PixelFormat, Place, Rect,
    Rgba8, RgbaBuffer,
};

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn palette(colors: u8) -> Palette {
    let colors =
        (0..colors).map(|i| Rgba8::new(i * 20, 255 - i * 9, 90, if i == 0 { 0 } else { 255 }));
    Palette::new(colors.collect()).unwrap()
}

fn malformed(reason: &'static str) -> HistoryFault {
    HistoryFault::Invalid(super::malformed(reason))
}

fn unknown(id: u32) -> HistoryFault {
    HistoryFault::Invalid(OctoError::BadReference {
        chunk: *b"hIST",
        id,
    })
}

/// A document that records its steps.
struct Script {
    doc: Document,
    info: Info,
    log: Log,
    entries: Vec<Entry>,
}

impl Script {
    fn new(doc: &Document) -> Self {
        let log = Log::new(doc, &Info::default()).unwrap().0;
        Self {
            doc: doc.clone(),
            info: Info::default(),
            log,
            entries: vec![Entry::Session(Session::default())],
        }
    }

    /// Makes an edit and records its step, if it made one. Returns the edits.
    fn step<T>(&mut self, f: impl FnOnce(&mut Document) -> T) -> (T, Vec<Op>) {
        let before = self.doc.recorded_steps();
        let out = f(&mut self.doc);
        if self.doc.recorded_steps() == before {
            return (out, Vec::new());
        }
        let copy = self.doc.clone();
        let edits = last_step(&mut self.doc, &self.info);
        assert_eq!(self.doc, copy, "recording changed the document");
        self.entries
            .push(Entry::Step(Step::new(Source::Tool, edits.clone())));
        (out, edits.into_iter().map(|edit| edit.0).collect())
    }

    fn undo(&mut self) {
        if self.doc.can_undo() {
            self.doc.undo().unwrap();
            self.entries.push(Entry::Undo);
        }
    }

    fn redo(&mut self) {
        if self.doc.can_redo() {
            self.doc.redo().unwrap();
            self.entries.push(Entry::Redo);
        }
    }

    /// Ends the session: a checkpoint and the segment.
    fn save(&mut self) {
        let hash = state_hash(&self.doc, &self.info).unwrap();
        self.entries.push(Entry::Checkpoint(hash));
        self.log.append(&self.entries).unwrap();
        self.entries = vec![Entry::Session(Session::default())];
    }
}

/// Replays to the end or to the first error.
fn last_step(doc: &mut Document, info: &Info) -> Vec<Edit> {
    let step = collect(doc, info, Last::Step, LIMITS.image_pixels);
    step.unwrap().unwrap().edits
}

fn run(log: &Log) -> Result<(Document, Info), HistoryError> {
    let mut replay = log.replay()?;
    while replay.advance()?.is_some() {}
    Ok(replay.into_parts())
}

/// A log on a 12x10 document with an indexed layer, id 2, whose image 3 (4x3 at (1, 1)) is
/// shown by cel 4, and a group, id 5. The steps of the setup are 1 to 3.
fn setup() -> Script {
    let doc = Document::with_palette(12, 10, palette(6), Some(0)).unwrap();
    let mut r = Script::new(&doc);
    r.step(|d| {
        d.add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap()
    });
    r.step(|d| {
        d.write_indexed(LayerId::new(2), 0, rect(1, 1, 4, 3), &[1; 12], None)
            .unwrap()
    });
    r.step(|d| d.add_group("group", Place::Top).unwrap());
    r
}

const INK: LayerId = LayerId::new(2);

const IMAGE: ImageId = ImageId::new(3);

const GROUP: LayerId = LayerId::new(5);

fn step(edits: Vec<Op>) -> Entry {
    let edits = edits.into_iter().map(Edit).collect();
    Entry::Step(Step::new(Source::Script, edits))
}

/// Makes one edit by hand after [`setup`] and returns what the replay says about it.
fn try_edits(edits: Vec<Op>) -> Result<Document, HistoryFault> {
    let mut r = setup();
    r.entries.push(step(edits));
    r.log.append(&r.entries).unwrap();
    let mut replay = r.log.replay().unwrap();
    for _ in 0..4 {
        replay.advance().unwrap();
    }
    assert_eq!(replay.document(), &r.doc);
    match replay.advance() {
        Ok(_) => Ok(replay.document().clone()),
        Err(error) => {
            assert_eq!((error.segment, error.step), (1, 4));
            // The failed step left nothing behind, and the replay stays failed.
            assert_eq!(replay.document(), &r.doc);
            assert_eq!(replay.step(), 3);
            assert_eq!(replay.advance().err(), Some(error.clone()));
            Err(error.reason)
        }
    }
}

fn fault(edit: Op) -> HistoryFault {
    try_edits(vec![edit]).unwrap_err()
}

/// Each method of a document records the edits it should, and they replay to the same
/// document, undone and redone too.
#[test]
fn every_edit_replays() {
    let mut r = setup();
    let props = |r: &Script, id: LayerId| r.doc.layer(id).unwrap().props.clone();

    let (_, edits) = r.step(|d| {
        d.write_indexed(INK, 0, rect(2, 1, 2, 1), &[3, 1], None)
            .unwrap()
    });
    assert_eq!(
        edits,
        [Op::Pixels {
            image: IMAGE,
            rect: rect(1, 0, 1, 1),
            delta: vec![1 ^ 3],
        }]
    );
    let (_, edits) = r.step(|d| d.set_blend_mode(INK, BlendMode::Multiply).unwrap());
    assert_eq!(
        edits,
        [Op::SetLayer {
            layer: INK,
            props: props(&r, INK),
        }]
    );
    let (paint, edits) = r.step(|d| {
        d.add_layer("paint", Place::Inside(GROUP), PixelFormat::Rgba)
            .unwrap()
    });
    assert_eq!(
        edits,
        [Op::AddLayer {
            layer: paint,
            parent: Some(GROUP),
            index: 0,
            format: Some(PixelFormat::Rgba),
            props: Props::new("paint"),
        }]
    );
    let (_, edits) = r.step(|d| d.move_layer(paint, Place::Below(INK)).unwrap());
    assert_eq!(
        edits,
        [Op::MoveLayer {
            layer: paint,
            parent: None,
            index: 0,
        }]
    );
    let (_, edits) = r.step(|d| d.add_frame(1).unwrap());
    let insert = Op::InsertFrame {
        index: 1,
        duration: 100,
    };
    assert_eq!(edits, [insert]);
    let (_, edits) = r.step(|d| d.set_frame_duration(1, 40).unwrap());
    let duration = Op::SetFrameDuration {
        frame: 1,
        duration: 40,
    };
    assert_eq!(edits, [duration]);
    let (_, edits) = r.step(|d| d.move_frame(0, 1).unwrap());
    assert_eq!(edits, [Op::MoveFrame { from: 0, to: 1 }]);
    let (_, edits) = r.step(|d| d.link_cel(INK, 1, 0).unwrap());
    let linked = r.doc.layer(INK).unwrap().cel(0).unwrap().id().get();
    assert_eq!(
        edits,
        [Op::SetCel {
            layer: INK,
            frame: 0,
            cel: CelData::new(linked, IMAGE, 1, 1),
        }]
    );
    let (_, edits) = r.step(|d| d.unlink_cel(INK, 0).unwrap());
    assert!(matches!(
        edits[..],
        [Op::AddImage { .. }, Op::SetCel { cel, .. }] if cel.id == linked
    ));
    let (_, edits) = r.step(|d| d.remove_cel(INK, 0).unwrap());
    assert_eq!(edits, [Op::RemoveCel { cel: linked }]);
    let (_, edits) = r.step(|d| d.resize_canvas(14, 9, -2, 1).unwrap());
    assert_eq!(
        edits,
        [Op::ResizeCanvas {
            width: 14,
            height: 9,
            dx: -2,
            dy: 1,
        }]
    );
    // A write past the image grows it.
    let (_, edits) = r.step(|d| {
        d.write_indexed(INK, 1, rect(4, 2, 1, 1), &[2], None)
            .unwrap()
    });
    let grow = Op::ResizeImage {
        image: IMAGE,
        x: 0,
        y: 0,
        width: 6,
        height: 3,
    };
    assert_eq!(
        edits,
        [
            grow,
            Op::Pixels {
                image: IMAGE,
                rect: rect(5, 0, 1, 1),
                delta: vec![2],
            }
        ]
    );
    r.info.palette_name = "Night".to_owned();
    r.info.color_names = vec![None, Some("ink".to_owned())];
    let (_, edits) = r.step(|d| d.set_palette(palette(8)).unwrap());
    assert_eq!(edits, [Edit::set_palette(&r.doc, &r.info).0]);
    let (_, edits) = r.step(|d| d.set_transparent_index(Some(5)).unwrap());
    assert_eq!(edits, [Edit::set_header(&r.doc, &r.info).0]);
    let (_, edits) = r.step(|d| d.set_color_mode(PixelFormat::Rgba));
    assert_eq!(edits, [Edit::set_header(&r.doc, &r.info).0]);
    let (_, edits) = r.step(|d| d.flip_layer(INK, 1, Flip::Horizontal).unwrap());
    assert!(!edits.is_empty());
    let (_, edits) = r.step(|d| d.remove_frame(0).unwrap());
    assert_eq!(edits, [Op::RemoveFrame { index: 0 }]);
    let (_, edits) = r.step(|d| d.remove_layer(GROUP).unwrap());
    assert_eq!(edits, [Op::RemoveLayer { layer: GROUP }]);

    let steps = r.entries.len() - 1;
    for _ in 0..steps {
        r.undo();
    }
    assert!(r.doc.roots().is_empty());
    // Undo takes back the names with the palette, which a document does not know about.
    let info = std::mem::take(&mut r.info);
    for _ in 0..steps {
        r.redo();
    }
    r.info = info;
    r.save();
    r.log.verify(&r.doc, &r.info).unwrap();
    let (doc, info) = run(&r.log).unwrap();
    assert_eq!((doc, info), (r.doc, r.info));
}

/// A stroke of many writes is few edits, and a growing cel changes its size once.
#[test]
fn a_stroke_is_joined() {
    let mut r = Script::new(&Document::with_palette(64, 64, palette(4), Some(0)).unwrap());
    let (ink, _) = r.step(|d| {
        d.add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap()
    });
    r.step(|d| {
        d.write_indexed(ink, 0, rect(30, 30, 2, 2), &[1; 4], None)
            .unwrap()
    });
    let (_, edits) = r.step(|d| {
        d.step(|d| {
            for i in 0..10 {
                d.write_indexed(ink, 0, rect(31 + i, 31 + i, 2, 2), &[2; 4], None)?;
            }
            Ok::<_, DocumentError>(())
        })
        .unwrap();
    });
    assert!(
        matches!(edits[..], [Op::ResizeImage { .. }, Op::Pixels { rect, .. }] if rect == self::rect(1, 1, 11, 11)),
        "{edits:?}"
    );
    // Two dots far apart stay apart.
    let (_, edits) = r.step(|d| {
        d.step(|d| {
            d.write_indexed(ink, 0, rect(0, 0, 1, 1), &[2], None)?;
            d.write_indexed(ink, 0, rect(63, 63, 1, 1), &[2], None)
        })
        .unwrap();
    });
    let pixels = |edit: &&Op| matches!(edit, Op::Pixels { .. });
    assert_eq!(edits.iter().filter(pixels).count(), 2);
    r.save();
    r.log.verify(&r.doc, &r.info).unwrap();
}

#[test]
fn edits_that_do_not_fit_stop_the_replay() {
    let invalid = |error: OctoError| HistoryFault::Invalid(error);
    let document = |error: DocumentError| invalid(OctoError::Document(error));
    let pixels = |image, rect, delta| Op::Pixels { image, rect, delta };
    let none = LayerId::new(90);
    let cel = |layer, frame, cel, image| Op::SetCel {
        layer,
        frame,
        cel: CelData::new(cel, image, 0, 0),
    };
    let add = |layer, parent, index| Op::AddLayer {
        layer: LayerId::new(layer),
        parent,
        index,
        format: None,
        props: Props::new("x"),
    };
    let image = |id, index| Op::AddImage {
        image: ImageId::new(id),
        pixels: Image::Indexed(IndexedBuffer::new(2, 2, index).unwrap()),
    };
    let resize = |x, y, width, height| Op::ResizeImage {
        image: IMAGE,
        x,
        y,
        width,
        height,
    };
    let cases = [
        (
            pixels(ImageId::new(9), rect(0, 0, 1, 1), vec![1]),
            unknown(9),
        ),
        (
            pixels(IMAGE, rect(3, 0, 2, 1), vec![1; 2]),
            malformed("a pixel edit reaches outside its image"),
        ),
        (
            pixels(IMAGE, rect(0, 0, 0, 1), vec![]),
            malformed("a pixel edit reaches outside its image"),
        ),
        (
            pixels(IMAGE, rect(u32::MAX, 0, u32::MAX, 1), vec![]),
            malformed("a pixel edit reaches outside its image"),
        ),
        (
            pixels(IMAGE, rect(0, 0, 2, 1), vec![1]),
            malformed("a pixel edit is shorter than its rectangle"),
        ),
        (
            pixels(IMAGE, rect(0, 0, 1, 1), vec![6]),
            document(DocumentError::IndexOutOfPalette {
                index: 7,
                colors: 6,
            }),
        ),
        (
            Op::SetLayer {
                layer: none,
                props: Props::new("x"),
            },
            unknown(90),
        ),
        (add(0, None, 0), invalid(OctoError::InvalidId(0))),
        (
            add(u32::MAX, None, 0),
            invalid(OctoError::InvalidId(u32::MAX)),
        ),
        (add(1, None, 0), invalid(OctoError::InvalidId(1))),
        (add(3, None, 0), invalid(OctoError::InvalidId(3))),
        (add(4, None, 0), invalid(OctoError::InvalidId(4))),
        (add(9, Some(none), 0), unknown(90)),
        (
            add(9, None, 3),
            malformed("a layer index is outside its list"),
        ),
        (
            add(9, None, u32::MAX as usize),
            malformed("a layer index is outside its list"),
        ),
        (Op::RemoveLayer { layer: none }, unknown(90)),
        (
            Op::MoveLayer {
                layer: GROUP,
                parent: Some(GROUP),
                index: 0,
            },
            malformed("a layer moves into its own subtree"),
        ),
        (
            Op::MoveLayer {
                layer: GROUP,
                parent: None,
                index: 2,
            },
            malformed("a layer index is outside its list"),
        ),
        (
            Op::InsertFrame {
                index: 2,
                duration: 1,
            },
            document(DocumentError::FrameOutOfRange { frame: 2, count: 1 }),
        ),
        (
            Op::InsertFrame {
                index: 1,
                duration: 0,
            },
            document(DocumentError::InvalidDuration(0)),
        ),
        (
            Op::RemoveFrame { index: 0 },
            document(DocumentError::LastFrame),
        ),
        (
            Op::MoveFrame { from: 0, to: 1 },
            document(DocumentError::FrameOutOfRange { frame: 1, count: 1 }),
        ),
        (
            Op::SetFrameDuration {
                frame: 0,
                duration: 65536,
            },
            document(DocumentError::InvalidDuration(65536)),
        ),
        (
            Op::ResizeCanvas {
                width: 0,
                height: 1,
                dx: 0,
                dy: 0,
            },
            document(DocumentError::CanvasSize {
                width: 0,
                height: 1,
            }),
        ),
        (
            Op::ResizeCanvas {
                width: 1,
                height: 1,
                dx: i32::MAX,
                dy: 0,
            },
            document(DocumentError::PositionOutOfRange),
        ),
        (cel(GROUP, 0, 9, IMAGE), unknown(5)),
        (cel(INK, 0, 9, ImageId::new(40)), unknown(40)),
        (
            cel(INK, 7, 9, IMAGE),
            document(DocumentError::FrameOutOfRange { frame: 7, count: 1 }),
        ),
        (cel(INK, 0, 5, IMAGE), invalid(OctoError::InvalidId(5))),
        (Op::RemoveCel { cel: 3 }, unknown(3)),
        (
            image(9, 1),
            malformed("a step adds an image that no cel shows"),
        ),
        (image(3, 1), invalid(OctoError::InvalidId(3))),
        (
            image(9, 6),
            document(DocumentError::IndexOutOfPalette {
                index: 6,
                colors: 6,
            }),
        ),
        (
            resize(1, 0, 3, 3),
            malformed("an image resize cuts off pixels that are not empty"),
        ),
        (resize(0, 0, 0, 3), malformed("an image is empty")),
        (
            resize(0, 0, 1 << 14, (1 << 12) + 1),
            invalid(OctoError::Limit(Limit::ImagePixels)),
        ),
        (
            resize(0, 0, u32::MAX, u32::MAX),
            invalid(OctoError::Limit(Limit::ImagePixels)),
        ),
        (
            resize(i32::MAX, 0, 1, 1),
            document(DocumentError::PositionOutOfRange),
        ),
        (
            Op::SetPalette {
                id: 8,
                name: String::new(),
                palette: palette(6),
                color_names: Vec::new(),
            },
            invalid(OctoError::Unsupported("alternate palettes")),
        ),
        (
            Op::SetPalette {
                id: 1,
                name: String::new(),
                palette: palette(1),
                color_names: Vec::new(),
            },
            document(DocumentError::IndexOutOfPalette {
                index: 1,
                colors: 1,
            }),
        ),
    ];
    for (edit, expected) in cases {
        let text = format!("{edit:?}");
        assert_eq!(fault(edit), expected, "{text}");
    }
    // An image of another layer, and one in the wrong format.
    let layer = |format| Op::AddLayer {
        layer: LayerId::new(9),
        parent: None,
        index: 0,
        format: Some(format),
        props: Props::new("x"),
    };
    assert_eq!(
        try_edits(vec![
            layer(PixelFormat::Indexed),
            cel(LayerId::new(9), 0, 10, IMAGE)
        ]),
        Err(invalid(OctoError::Unsupported(
            "images shared by cels of different layers"
        )))
    );
    assert_eq!(
        try_edits(vec![
            layer(PixelFormat::Rgba),
            image(11, 1),
            cel(LayerId::new(9), 0, 10, ImageId::new(11)),
        ]),
        Err(malformed("an image's format differs from its layer's"))
    );
    // A hidden color, which no other reader would know about.
    let hidden = RgbaBuffer::from_bytes(1, 1, vec![9, 0, 0, 0]).unwrap();
    assert_eq!(
        fault(Op::AddImage {
            image: ImageId::new(9),
            pixels: Image::Rgba(hidden),
        }),
        malformed("a pixel with alpha 0 has a color")
    );
    // A new cel in place of the old one takes its image along.
    let doc = try_edits(vec![image(9, 2), cel(INK, 0, 10, ImageId::new(9))]).unwrap();
    assert_eq!(doc.layer(INK).unwrap().cel(0).unwrap().id().get(), 10);
}

/// Layers nest at most 32 levels, also when a subtree moves.
#[test]
fn nesting_is_limited() {
    let group = |id: u32, parent: Option<u32>| Op::AddLayer {
        layer: LayerId::new(id),
        parent: parent.map(LayerId::new),
        index: 0,
        format: None,
        props: Props::new("g"),
    };
    let chain = |levels: u32| -> Vec<Op> {
        (0..levels)
            .map(|i| group(100 + i, (i > 0).then_some(99 + i)))
            .collect()
    };
    assert!(try_edits(chain(32)).is_ok());
    let deep = Err(HistoryFault::Invalid(OctoError::TooDeep));
    assert_eq!(try_edits(chain(33)), deep);
    let mut moved = chain(31);
    moved.push(group(200, None));
    moved.push(group(201, Some(200)));
    moved.push(Op::MoveLayer {
        layer: LayerId::new(200),
        parent: Some(LayerId::new(130)),
        index: 0,
    });
    assert_eq!(try_edits(moved), deep);
}

/// A replay stays within the counts and the pixels a file may hold.
#[test]
fn documents_stay_within_the_limits_of_a_file() {
    let limit = |limit| Err(HistoryFault::Invalid(OctoError::Limit(limit)));
    let frame = Op::InsertFrame {
        index: 1,
        duration: 1,
    };
    assert_eq!(try_edits(vec![frame; 65535]), limit(Limit::Frames));
    let layer = |id, format| Op::AddLayer {
        layer: LayerId::new(id),
        parent: None,
        index: 0,
        format,
        props: Props::new(""),
    };
    let mut many = Document::new(1, 1).unwrap();
    for _ in 0..65535 {
        many.add_group("", Place::Top).unwrap();
    }
    let error = crafted(&Script::new(&many), vec![layer(1 << 20, None)]).unwrap_err();
    assert_eq!(Err(error.reason), limit(Limit::Layers));

    // The image of the setup and three more grow to 64 Mi pixels each, which is all a file
    // may hold.
    let mut edits = vec![layer(20, Some(PixelFormat::Indexed))];
    let grow = |image| Op::ResizeImage {
        image: ImageId::new(image),
        x: 0,
        y: 0,
        width: 1 << 13,
        height: 1 << 13,
    };
    for i in 1..4 {
        edits.push(Op::InsertFrame {
            index: i as usize,
            duration: 1,
        });
        edits.push(Op::AddImage {
            image: ImageId::new(20 + i),
            pixels: Image::Indexed(IndexedBuffer::new(1, 1, 1).unwrap()),
        });
        edits.push(Op::SetCel {
            layer: LayerId::new(20),
            frame: i as usize,
            cel: CelData::new(30 + i, ImageId::new(20 + i), 0, 0),
        });
        edits.push(grow(20 + i));
    }
    assert!(try_edits(edits.clone()).is_ok());
    edits.push(grow(IMAGE.get()));
    assert!(try_edits(edits.clone()).is_ok());
    edits.push(Op::AddImage {
        image: ImageId::new(50),
        pixels: Image::Indexed(IndexedBuffer::new(1, 1, 1).unwrap()),
    });
    assert_eq!(try_edits(edits), limit(Limit::TotalPixels));
}

#[test]
fn append_checks_sessions_and_limits() {
    let mut log = Log::new(&Document::new(4, 4).unwrap(), &Info::default())
        .unwrap()
        .0;
    let session = || Entry::Session(Session::default());
    let error = |reason| {
        Err(OctoError::Malformed {
            chunk: *b"hIST",
            reason,
        })
    };
    let before = log.clone();
    assert_eq!(log.append(&[]), Ok(()));
    assert_eq!(
        log.append(&[Entry::Undo]),
        error("the log does not start with a session")
    );
    assert_eq!(
        log.append(&[session(), session()]),
        error("a session starts inside a segment")
    );
    let hash = state_hash(&Document::new(4, 4).unwrap(), &Info::default()).unwrap();
    assert_eq!(
        log.append(&[session(), Entry::Gap(hash)]),
        error("a gap has no keyframe after it")
    );
    let mut long = Step::new(Source::Tool, Vec::new());
    long.tool = "x".repeat((64 << 10) + 1);
    assert_eq!(
        log.append(&[session(), Entry::Step(long)]),
        Err(OctoError::Limit(Limit::Name))
    );
    let edits = vec![Op::RemoveCel { cel: 1 }; (1 << 20) + 1];
    assert_eq!(
        log.append(&[session(), step(edits)]),
        Err(OctoError::Limit(Limit::StepEdits))
    );
    let edits = vec![
        Op::Pixels {
            image: ImageId::new(1),
            rect: rect(0, 0, 1, 1),
            delta: vec![0; 129 << 20],
        };
        2
    ];
    assert_eq!(
        log.append(&[session(), step(edits)]),
        Err(OctoError::Limit(Limit::HistorySegment))
    );
    assert_eq!(log, before);
    log.append(&[session()]).unwrap();
    assert_eq!(
        log.append(&[session()]),
        error("a session starts before the last one ended with a checkpoint")
    );
    assert_eq!(
        run(&log).unwrap_err().reason,
        malformed("the log does not end with a checkpoint")
    );
}

fn any_edit() -> impl Strategy<Value = Op> {
    let id = any::<u32>();
    let layer = id.prop_map(LayerId::new);
    let parent = (0..u32::MAX).prop_map(|id| (id != 0).then_some(LayerId::new(id)));
    let index = (0..=u32::MAX).prop_map(|i| i as usize);
    let format = prop_oneof![Just(PixelFormat::Indexed), Just(PixelFormat::Rgba)];
    let props = (".{0,6}", any::<[bool; 3]>(), any::<u8>(), 0..11usize).prop_map(
        |(name, [visible, locked, collapsed], opacity, mode)| Props {
            name,
            visible,
            locked,
            collapsed,
            opacity,
            blend: BlendMode::ALL[mode],
        },
    );
    let area = (id, id, id, id).prop_map(|(x, y, w, h)| rect(x, y, w, h));
    let bytes = proptest::collection::vec(any::<u8>(), 0..40);
    let grid = any::<(i16, i16, u16, u16)>().prop_map(|(x, y, w, h)| {
        let mut info = Info::default();
        (info.grid.x, info.grid.y, info.grid.width, info.grid.height) = (x, y, w, h);
        info.grid
    });
    let name = proptest::option::of(".{0,4}");
    prop_oneof![
        (id, area, bytes).prop_map(|(image, rect, delta)| Op::Pixels {
            image: ImageId::new(image),
            rect,
            delta
        }),
        (layer.clone(), props.clone()).prop_map(|(layer, props)| Op::SetLayer { layer, props }),
        (
            layer.clone(),
            parent.clone(),
            index.clone(),
            proptest::option::of(format.clone()),
            props
        )
            .prop_map(|(layer, parent, index, format, props)| Op::AddLayer {
                layer,
                parent,
                index,
                format,
                props
            }),
        layer.clone().prop_map(|layer| Op::RemoveLayer { layer }),
        (layer.clone(), parent, index.clone()).prop_map(|(layer, parent, index)| {
            Op::MoveLayer {
                layer,
                parent,
                index,
            }
        }),
        (index.clone(), id).prop_map(|(index, duration)| Op::InsertFrame { index, duration }),
        index.clone().prop_map(|index| Op::RemoveFrame { index }),
        (index.clone(), index.clone()).prop_map(|(from, to)| Op::MoveFrame { from, to }),
        (index.clone(), id).prop_map(|(frame, duration)| Op::SetFrameDuration { frame, duration }),
        any::<(u32, u32, i32, i32)>().prop_map(|(width, height, dx, dy)| Op::ResizeCanvas {
            width,
            height,
            dx,
            dy
        }),
        (layer, index, any::<(u32, u32, i32, i32, u8)>()).prop_map(
            |(layer, frame, (id, image, x, y, opacity))| Op::SetCel {
                layer,
                frame,
                cel: CelData {
                    id,
                    image: ImageId::new(image),
                    x,
                    y,
                    opacity,
                },
            }
        ),
        id.prop_map(|cel| Op::RemoveCel { cel }),
        (id, 1..5u32, 1..5u32, any::<[u8; 64]>(), any::<bool>()).prop_map(
            |(image, w, h, bytes, rgba)| {
                let count = (w * h) as usize;
                let pixels = if rgba {
                    Image::Rgba(RgbaBuffer::from_bytes(w, h, bytes[..count * 4].to_vec()).unwrap())
                } else {
                    let bytes = bytes[..count].to_vec();
                    Image::Indexed(IndexedBuffer::from_pixels(w, h, bytes).unwrap())
                };
                Op::AddImage {
                    image: ImageId::new(image),
                    pixels,
                }
            }
        ),
        any::<(u32, i32, i32, u32, u32)>().prop_map(|(image, x, y, width, height)| {
            Op::ResizeImage {
                image: ImageId::new(image),
                x,
                y,
                width,
                height,
            }
        }),
        (
            id,
            ".{0,4}",
            proptest::collection::vec((any::<[u8; 4]>(), name), 1..9)
        )
            .prop_map(|(id, name, colors)| {
                let (colors, mut color_names): (Vec<_>, Vec<_>) = colors
                    .into_iter()
                    .map(|([r, g, b, a], name)| (Rgba8::new(r, g, b, a), name))
                    .unzip();
                while color_names.last().is_some_and(Option::is_none) {
                    color_names.pop();
                }
                Op::SetPalette {
                    id,
                    name,
                    palette: Palette::new(colors).unwrap(),
                    color_names,
                }
            }),
        (format, any::<(Option<u8>, u8, u8)>(), grid, ".{0,6}").prop_map(
            |(color_mode, (transparent, pixel_width, pixel_height), grid, name)| {
                Op::SetHeader {
                    color_mode,
                    transparent,
                    pixel_width,
                    pixel_height,
                    grid,
                    name,
                }
            }
        ),
        // Edits of later versions, 16 included, which this one does not hold.
        (
            prop_oneof![Just(0u16), Just(16), 18..=u16::MAX],
            proptest::collection::vec(any::<u8>(), 0..9)
        )
            .prop_map(|(op, body)| Op::Unknown { op, body }),
    ]
}

fn any_entry() -> impl Strategy<Value = Entry> {
    let source = prop_oneof![
        Just(Source::Tool),
        Just(Source::Import),
        Just(Source::Generated),
        Just(Source::Script),
        Just(Source::Compaction),
        Just(Source::Undo),
        (6..=u8::MAX).prop_map(Source::Unknown),
    ];
    let edits = proptest::collection::vec(any_edit(), 0..5);
    prop_oneof![
        4 => (any::<u32>(), source, ".{0,8}", edits).prop_map(|(delay, source, tool, edits)| {
            let mut step = Step::new(source, edits.into_iter().map(Edit).collect());
            step.delay = delay;
            step.tool = tool;
            Entry::Step(step)
        }),
        1 => Just(Entry::Undo),
        1 => Just(Entry::Redo),
        1 => any::<(u16, [u8; 32])>()
            .prop_map(|(minor, hash)| Entry::Checkpoint(StateHash { minor, hash })),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    /// Entries read back as they were appended, whatever they say.
    #[test]
    fn entries_survive_a_segment(entries in proptest::collection::vec(any_entry(), 0..12)) {
        let session = Session {
            engine: "0.8.0".to_owned(),
            start: 12,
            ..Session::default()
        };
        let entries: Vec<Entry> = [Entry::Session(session)].into_iter().chain(entries).collect();
        let mut log = Log::new(&Document::new(4, 4).unwrap(), &Info::default()).unwrap().0;
        log.append(&entries).unwrap();
        let segment = log.segments().next().unwrap().unwrap();
        let read: Vec<Entry> = segment.entries().map(Result::unwrap).collect();
        prop_assert_eq!(read, entries);
    }
}

/// Replays a log to its end.
fn play(log: &Log) -> Replay {
    let mut replay = log.replay().unwrap();
    while replay.advance().unwrap().is_some() {}
    replay
}

/// What a step costs of the undo data of a replay follows from the file alone
/// (spec/octo.md, section 6.5).
#[test]
fn undo_costs_what_the_spec_says() {
    let mut r = setup();
    let replay = |r: &Script| {
        let mut log = r.log.clone();
        log.append(&r.entries).unwrap();
        let mut replay = log.replay().unwrap();
        for _ in &r.entries {
            replay.advance().unwrap();
        }
        replay
    };
    // Delay, source, an empty tool and the edit count, then an op and a length per edit.
    let step = |body: u64| 64 + 13 + 64 + 6 + body;
    // `LAYR` has 38 bytes and the name, and its edit an index.
    let image = 16 + 12;
    let cel = 28;
    let setup = step(4 + 38 + 3) + (step(image) + 64 + 6 + cel) + step(4 + 38 + 5);
    assert_eq!(replay(&r).held, setup);
    // The image of 4x3 pixels leaves with the layer, and comes back when that is undone.
    r.step(|d| d.remove_layer(INK).unwrap());
    assert_eq!(replay(&r).held, setup + step(4) + 12);
    r.undo();
    assert_eq!(replay(&r).held, setup + step(4));
    // Undoing the step that added the image takes it out again.
    r.undo();
    r.undo();
    assert_eq!(replay(&r).held, setup + step(4) + 12);
    // A new step forgets the undone ones.
    r.step(|d| d.set_visible(INK, false).unwrap());
    assert_eq!(replay(&r).held, step(4 + 38 + 3) + step(4 + 28 + 3));
}

/// Undo past dropped undo data has its own error. A test of the real limit would need
/// 1 GiB, so this one sets the count.
#[test]
fn undo_past_dropped_data_is_an_error() {
    let mut r = Script::new(&Document::new(4, 4).unwrap());
    for name in ["a", "b"] {
        r.step(|d| d.add_group(name, Place::Top).unwrap());
    }
    r.entries.extend([Entry::Undo, Entry::Undo]);
    r.log.append(&r.entries).unwrap();

    let mut replay = r.log.replay().unwrap();
    for _ in 0..2 {
        replay.advance().unwrap();
    }
    // The first step goes when the second one passes the limit by one byte.
    let cost = replay.held;
    replay.held = CAPS.undo - cost + 1;
    replay.advance().unwrap();
    assert!(matches!(
        replay.advance(),
        Ok(Some(Event::Undo { number: 2, .. }))
    ));
    let error = replay.advance().unwrap_err();
    assert_eq!((error.step, error.reason), (2, HistoryFault::UndoLimit));
    assert_eq!(replay.document().roots().len(), 1);

    // At the limit both stay.
    let mut replay = r.log.replay().unwrap();
    for _ in 0..2 {
        replay.advance().unwrap();
    }
    replay.held = CAPS.undo - cost;
    for _ in 0..3 {
        replay.advance().unwrap();
    }
    assert!(replay.document().roots().is_empty());
}

/// Names in the state of a replay stay within the string total of a file.
#[test]
fn names_stay_within_the_limit_of_a_file() {
    let layer = |id: u32, len: usize| Op::AddLayer {
        layer: LayerId::new(id),
        parent: None,
        index: 0,
        format: None,
        props: Props::new(&"n".repeat(len)),
    };
    // The setup has layers named `ink` and `group`, so 8 bytes are gone.
    let full: Vec<Op> = (0..1024)
        .map(|i| layer(100 + i, (64 << 10) - if i == 0 { 8 } else { 0 }))
        .collect();
    let mut over = full.clone();
    over.push(layer(3000, 1));
    assert!(try_edits(full).is_ok());
    assert_eq!(
        try_edits(over),
        Err(HistoryFault::Invalid(OctoError::Limit(Limit::Strings)))
    );
}

/// A keyframe reads back however its chunks are spread over parts.
#[test]
fn keyframes_split_into_parts() {
    let mut r = setup();
    r.step(|d| {
        d.write_indexed(
            INK,
            0,
            Rect {
                x: 1,
                y: 1,
                width: 4,
                height: 1,
            },
            &[0; 4],
            None,
        )
        .unwrap()
    });
    let whole = keyframe(&r.doc, &r.info, 9, Margins::Kept, KEYFRAME_PART).unwrap();
    assert_eq!(whole.len(), 1);
    let raw = |parts: &[Arc<OutChunk>]| -> Vec<Vec<u8>> {
        let payloads = parts.iter().map(|c| c.as_chunk().payload().unwrap());
        payloads.map(Cow::into_owned).collect()
    };
    let stream = raw(&whole)[0][KeyframeHeader::LEN..].to_vec();
    for max in 0..stream.len() + KeyframeHeader::LEN + 1 {
        let parts = keyframe(&r.doc, &r.info, 9, Margins::Kept, max).unwrap();
        let payloads = raw(&parts);
        assert_eq!(keyframe_len(&parts), Ok(parts.len()));
        let joined: Vec<u8> = payloads
            .iter()
            .flat_map(|p| p[KeyframeHeader::LEN..].to_vec())
            .collect();
        assert_eq!(joined, stream);
        for payload in &payloads {
            // Longer than the limit only for a single chunk.
            let len = u32::from_le_bytes(payload[12..16].try_into().unwrap()) as usize;
            assert!(payload.len() <= max || payload.len() == 12 + CHUNK_OVERHEAD + len);
        }
        let read = read_keyframe(&parts).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((read.step, read.minor), (9, 0));
        // The images keep their empty margins.
        assert_eq!((&read.doc, &read.info), (&r.doc, &r.info));

        if parts.len() > 1 {
            // A part that is missing, comes twice, or belongs to another keyframe.
            let is_broken = |parts: &[Arc<OutChunk>]| read_keyframe(parts).is_err();
            assert!(is_broken(&parts[..parts.len() - 1]));
            assert!(is_broken(&parts[1..]));
            let mut twice = parts.clone();
            twice.insert(1, parts[0].clone());
            assert!(is_broken(&twice));
            let other = keyframe(&r.doc, &r.info, 8, Margins::Kept, max).unwrap();
            let mixed = [&parts[..1], &other[1..]].concat();
            assert!(is_broken(&mixed));
            // A log starts and ends with all parts of it.
            let mut log = Log { chunks: parts };
            assert!(log.ends_at(&r.doc, &r.info).unwrap());
            log.append(&[Entry::Session(Session::default()), Entry::Undo])
                .unwrap();
            assert!(log.replay().unwrap().advance().unwrap().is_some());
        }
    }
}

/// A log on a document whose images are larger than what is visible, and that has a cel
/// without a visible pixel, goes on with that document.
#[test]
fn keyframes_keep_margins_and_empty_cels() {
    let mut r = setup();
    r.step(|d| {
        d.write_indexed(
            INK,
            0,
            Rect {
                x: 1,
                y: 1,
                width: 4,
                height: 3,
            },
            &[0; 12],
            None,
        )
        .unwrap()
    });
    r.save();
    r.log.set_keyframe(&r.doc, &r.info).unwrap();
    r.step(|d| {
        d.write_indexed(
            INK,
            0,
            Rect {
                x: 4,
                y: 3,
                width: 1,
                height: 1,
            },
            &[2],
            None,
        )
        .unwrap()
    });
    r.save();
    let replay = play(&r.log);
    assert_eq!(replay.document(), &r.doc);
    r.log.verify(&r.doc, &r.info).unwrap();
}

/// Undoing a step that grows and crops one image many times holds one buffer at a time.
#[test]
fn undo_allocates_one_resize_buffer_at_a_time() {
    let mut r = Script::new(&Document::new(64, 64).unwrap());
    let (ink, _) = r.step(|d| d.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap());
    r.step(|d| {
        d.write_rgba(ink, 0, rect(0, 0, 1, 1), &[1, 2, 3, 255], None)
            .unwrap()
    });
    let image = r.doc.layer(ink).unwrap().cel(0).unwrap().image_id();
    let resize = |side| {
        Edit(Op::ResizeImage {
            image,
            x: 0,
            y: 0,
            width: side,
            height: side,
        })
    };
    let edits = (0..50).flat_map(|_| [resize(100), resize(1)]).collect();
    r.entries.push(Entry::Step(Step::new(Source::Tool, edits)));
    r.entries.extend([Entry::Undo, Entry::Redo]);
    r.save();
    crate::history::blank::take_peak();
    r.log.verify(&r.doc, &r.info).unwrap();
    assert_eq!(crate::history::blank::take_peak(), 100 * 100);
}

/// The undo data of a palette step takes about the bytes of its entry, not a slot for every
/// color without a name.
#[test]
fn undone_color_names_take_what_the_file_does() {
    let mut names = vec![None; 256];
    names[255] = Some("last".to_owned());
    let packed = PackedNames::pack(&names);
    assert_eq!(packed.unpack(), names);
    // An entry has 4 bytes of color, 1 of flags and the name for each color.
    assert!(packed.size() <= 256 * 5 + 4, "{}", packed.size());
    for names in [
        Vec::new(),
        vec![None],
        vec![Some(String::new()), None, Some("a".to_owned()), None],
    ] {
        assert_eq!(PackedNames::pack(&names).unpack(), names);
    }
    // What an edit takes besides: the spec counts 64 bytes and its length.
    const { assert!(ACT_SIZE <= 160) };
}

/// Adds a segment with nothing but a note of an unknown kind.
fn add_note(log: &mut Log) {
    let tail = log.tail().unwrap();
    let note = [200, 1, 0, 0, 0, 7];
    let (chunk, _) = segment(tail.step + 1, &tail.hash, 1, &note).unwrap();
    log.replace_end(log.chunks.len(), vec![chunk]).unwrap();
}

/// Notes never change the document, so the log ends where it did before them.
#[test]
fn notes_at_the_end_do_not_count() {
    let mut r = setup();
    r.save();
    let check = |log: &Log| {
        assert!(log.ends_at(&r.doc, &r.info).unwrap());
        assert_eq!(log.tail().unwrap().closed, Some(true));
        log.verify(&r.doc, &r.info).unwrap();
        let (kept, new) = log.for_file(&r.doc, &r.info, false).unwrap();
        assert_eq!((kept, new.len()), (&log.chunks[..], 0));
        // Recording goes on without a gap, and a change that nobody recorded is one.
        let mut info = r.info.clone();
        info.history = Some(log.clone());
        let mut doc = r.doc.clone();
        let mut recorder = Recorder::new(&doc, &info).unwrap();
        doc.set_opacity(INK, 9).unwrap();
        let (kept, new) = log.for_file(&doc, &info, false).unwrap();
        let marked = Log {
            chunks: [kept, &new].concat(),
        };
        assert!(marked.chunks.len() > log.chunks.len());
        marked.verify(&doc, &info).unwrap();
        recorder.save(&mut doc, &mut info).unwrap();
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).unwrap();
        assert_eq!(log.last_step(), Ok(4));
        let entries = log
            .segments()
            .flat_map(|s| s.unwrap().entries().collect::<Vec<_>>());
        assert!(
            !entries
                .map(Result::unwrap)
                .any(|e| matches!(e, Entry::Gap(_)))
        );
    };
    let mut log = r.log.clone();
    add_note(&mut log);
    check(&log);
    add_note(&mut log);
    check(&log);
    // After a keyframe.
    let mut log = r.log.clone();
    log.set_keyframe(&r.doc, &r.info).unwrap();
    add_note(&mut log);
    check(&log);

    // A session that is open stays open, and before the first one there is none.
    let mut log = r.log.clone();
    log.append(&r.entries).unwrap();
    add_note(&mut log);
    assert_eq!(log.tail().unwrap().closed, Some(false));
    assert!(!log.ends_at(&r.doc, &r.info).unwrap());
    let mut log = Log::new(&r.doc, &r.info).unwrap().0;
    add_note(&mut log);
    assert_eq!(log.tail().unwrap().closed, None);
    assert!(log.ends_at(&r.doc, &r.info).unwrap());
}

/// A signature says nothing about the document, also between the parts of a keyframe.
#[test]
fn signatures_do_not_split_the_last_keyframe() {
    let mut r = setup();
    r.save();
    let signature = Arc::new(OutChunk::stored(HSIG, Vec::new()).unwrap());
    let parts = keyframe(&r.doc, &r.info, 3, Margins::Kept, 0).unwrap();
    assert!(parts.len() > 2);
    let mut log = r.log.clone();
    let start = log.chunks.len();
    for part in parts {
        log.chunks.extend([part, signature.clone()]);
    }
    log.verify(&r.doc, &r.info).unwrap();
    assert!(log.ends_at(&r.doc, &r.info).unwrap());
    let (kept, new) = log.for_file(&r.doc, &r.info, false).unwrap();
    assert_eq!((kept, new.len()), (&log.chunks[..], 0));
    // Another keyframe replaces all parts.
    log.set_keyframe(&r.doc, &r.info).unwrap();
    assert_eq!(log.chunks.len(), start + 1);
    log.verify(&r.doc, &r.info).unwrap();
}

/// Keyframe parts that say another one follows, and none ends.
#[test]
fn a_search_reads_each_keyframe_part_once() {
    let part = [&[0; 10][..], &[1, 0]].concat();
    let part = Arc::new(OutChunk::stored(HKEY, part).unwrap());
    let log = Log {
        chunks: vec![part; 500],
    };
    HEADERS_READ.set(0);
    assert_eq!(log.keyframe_before(u64::MAX), Ok(0));
    assert_eq!(HEADERS_READ.get(), 500);
}

/// Two places of an image that no image can hold together do not meet in one edit.
#[test]
fn a_run_of_writes_stays_within_the_image_limit() {
    let mut r = setup();
    let ink = LayerId::new(2);
    r.save();
    r.step(|d| {
        d.write_indexed(ink, 0, rect(0, 0, 12, 10), &[1; 120], None)
            .unwrap()
    });
    r.step(|d| {
        let mut pixels = [0; 120];
        pixels[119] = 1;
        d.write_indexed(ink, 0, rect(0, 0, 12, 10), &pixels, None)
            .unwrap()
    });
    r.step(|d| d.set_cel_position(ink, 0, -8, -6).unwrap());
    let mut log = r.log.clone();
    let mut entries = r.entries.clone();
    r.step(|d| {
        d.step(|d| {
            d.crop_cel(ink, 0)?;
            d.write_indexed(ink, 0, rect(11, 9, 1, 1), &[2], None)
        })
        .unwrap()
    });
    // Around both places the image would have 20x16 pixels.
    let largest = |edits: &[Edit]| {
        let sides = edits.iter().map(|edit| match edit.0 {
            Op::ResizeImage { width, height, .. } => width * height,
            _ => 0,
        });
        sides.max().unwrap()
    };
    let edits = |doc: &mut Document, limit| {
        let step = collect(doc, &Info::default(), Last::Step, limit);
        step.unwrap().unwrap().edits
    };
    assert_eq!(largest(&edits(&mut r.doc, 1000)), 20 * 16);
    let split = edits(&mut r.doc, 120);
    assert!(largest(&split) <= 120);
    entries.push(Entry::Step(Step::new(Source::Tool, split)));
    entries.push(Entry::Checkpoint(state_hash(&r.doc, &r.info).unwrap()));
    log.append(&entries).unwrap();
    assert_eq!(log.verify(&r.doc, &r.info), Ok(()));
}

/// The rows of a fill are put together once and not again for each row.
#[test]
fn a_fill_of_many_rows_is_joined_once() {
    let mut r = Script::new(&Document::new(300, 300).unwrap());
    let (ink, _) = r.step(|d| d.add_layer("ink", Place::Top, PixelFormat::Rgba).unwrap());
    let spans: Vec<_> = crate::ellipse((0, 0), (299, 299), crate::Style::Fill).collect();
    let count: usize = spans.iter().map(|s| (s.right - s.left + 1) as usize).sum();
    PIXELS_JOINED.set(0);
    let (_, edits) = r.step(|d| {
        d.write_spans(ink, 0, &spans, &[7, 8, 9, 255].repeat(count))
            .unwrap()
    });
    // A stroke over the ellipse is one step with one patch too.
    r.step(|d| {
        d.write_spans(ink, 0, &spans, &[1, 8, 9, 255].repeat(count))
            .unwrap()
    });
    r.save();
    r.log.verify(&r.doc, &r.info).unwrap();
    assert!(edits.len() <= 2);
    assert_eq!(PIXELS_JOINED.get(), 300 * 300);
}

/// A step written by hand, on top of what `r` recorded.
fn crafted(r: &Script, edits: Vec<Op>) -> Result<Vec<Event>, HistoryError> {
    let mut log = r.log.clone();
    let mut entries = r.entries.clone();
    let edits = edits.into_iter().map(Edit).collect();
    entries.push(Entry::Step(Step::new(Source::Tool, edits)));
    log.append(&entries).unwrap();
    let mut replay = log.replay()?;
    let mut events = Vec::new();
    for _ in 0..entries.len() {
        events.extend(replay.advance()?);
    }
    Ok(events)
}

/// The images of a file have no empty margins. A log that goes on after reading one says so
/// in 39 bytes and does not store the document again.
#[test]
fn a_reopened_document_is_cropped() {
    let mut r = Script::new(&Document::with_palette(16, 16, palette(4), Some(0)).unwrap());
    let (ink, _) = r.step(|d| {
        d.add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap()
    });
    let (bare, _) = r.step(|d| d.add_layer("bare", Place::Top, PixelFormat::Rgba).unwrap());
    r.step(|d| {
        d.write_rgba(bare, 0, rect(3, 3, 2, 2), &[9; 16], None)
            .unwrap()
    });
    r.step(|d| {
        d.write_rgba(bare, 0, rect(3, 3, 2, 2), &[0; 16], None)
            .unwrap()
    });
    r.step(|d| {
        d.write_indexed(ink, 0, rect(2, 2, 8, 8), &[1; 64], None)
            .unwrap()
    });
    r.step(|d| d.add_frame(1).unwrap());
    r.step(|d| d.link_cel(ink, 0, 1).unwrap());
    r.step(|d| {
        let top = [0; 24];
        d.write_indexed(ink, 0, rect(2, 2, 8, 3), &top, None)
            .unwrap()
    });
    r.save();
    let mut info = r.info.clone();
    info.history = Some(r.log.clone());
    let options = crate::octo::ReadOptions { allow_draft: true };
    let bytes = crate::octo::write(&r.doc, &info).unwrap();
    let (doc, _) = crate::octo::read(&bytes, &options).unwrap().into_parts();
    let size = |d: &Document| d.layer(ink).unwrap().cel(1).unwrap().height();
    assert_eq!((size(&r.doc), size(&doc)), (8, 5));
    assert!(doc.layer(bare).unwrap().cel(0).is_none());

    let hash = state_hash(&doc, &info).unwrap();
    r.entries = vec![Entry::Session(Session::default()), Entry::Reopened(hash)];
    let mut undo = r.log.clone();
    r.doc = doc.clone();
    r.log.append(&std::mem::take(&mut r.entries)).unwrap();
    // It ends a session as a checkpoint does.
    assert!(r.log.ends_at(&doc, &info).unwrap());
    r.log.verify(&doc, &info).unwrap();
    let mut replay = r.log.replay().unwrap();
    while let Some(event) = replay.advance().unwrap() {
        if let Event::Reopened { checked } = event {
            assert!(checked);
        }
    }
    assert_eq!(replay.document(), &doc);
    // An edit names places in the cropped image.
    r.step(|d| {
        d.write_indexed(ink, 1, rect(4, 7, 1, 1), &[2], None)
            .unwrap()
    });
    r.save();
    r.log.verify(&r.doc, &r.info).unwrap();

    // There is nothing to undo, and another state is an error.
    let session = Entry::Session(Session::default());
    undo.append(&[session.clone(), Entry::Reopened(hash), Entry::Undo])
        .unwrap();
    let fault = |log: &Log| log.verify(&doc, &info).unwrap_err().reason;
    assert_eq!(fault(&undo), HistoryFault::NothingToUndo);
    let mut wrong = r.log.clone();
    wrong.append(&[session, Entry::Reopened(hash)]).unwrap();
    assert_eq!(fault(&wrong), HistoryFault::Checkpoint);
}

/// A step may touch 512 Mi pixels, counted from the log and not from what this library does.
#[test]
fn a_step_has_a_limit_on_its_work() {
    let duration = Op::SetFrameDuration {
        frame: 0,
        duration: 5,
    };
    let mut doc = Document::new(8, 8).unwrap();
    for _ in 0..4000 {
        doc.add_group("", Place::Top).unwrap();
    }
    let r = Script::new(&doc);
    let most = usize::try_from(CAPS.work / (1 + 16 * 4000)).unwrap();
    let steps = |n| crafted(&r, vec![duration.clone(); n]).map(drop);
    assert_eq!((most, steps(most)), (8388, Ok(())));
    assert_eq!(
        steps(most + 1).unwrap_err().reason,
        HistoryFault::Invalid(OctoError::Limit(Limit::StepPixels))
    );
}

/// The numbers of spec/octo.md, sections 6.3, 6.5 and 8. Files depend on all but the last
/// two.
#[test]
fn the_limits_are_those_of_the_spec() {
    assert_eq!(CAPS.segment, 268_435_456);
    assert_eq!(CAPS.log, 4_294_967_296);
    assert_eq!(CAPS.chunks, 1_048_576);
    assert_eq!(CAPS.undo, 1_073_741_824);
    assert_eq!(CAPS.work, 536_870_912);
    assert_eq!(CAPS.keyframe_distance, 1_048_576);
    assert_eq!(CAPS.flush, 262_144);
}

/// A document without layers and with this many frames.
fn long_film(frames: usize) -> Document {
    let mut doc = Document::new(8, 8).unwrap();
    let m = doc.model_mut();
    m.durations = vec![100; frames];
    // Moving a frame among equal ones is no edit.
    m.durations[frames - 1] = 90;
    m.frame_keys = FrameKeys::new(frames);
    doc
}

/// Inserting, removing and moving a frame shifts the list of frames, so such edits count the
/// frames, and a step with very many of them is refused.
#[test]
fn work_counts_frames() {
    let r = Script::new(&long_film(65_534));
    let insert = Op::InsertFrame {
        index: 0,
        duration: 9,
    };
    let remove = Op::RemoveFrame { index: 0 };
    let moved = Op::MoveFrame {
        from: 0,
        to: 65_533,
    };
    // One edit is 1 and 65,534 / 16, rounded down.
    let caps = Caps {
        work: 4096 * 10,
        ..CAPS
    };
    let _caps = LowCaps::set(caps);
    let steps = |edits: Vec<Op>| crafted(&r, edits).map(drop).map_err(|error| error.reason);
    let refused = Err(HistoryFault::Invalid(OctoError::Limit(Limit::StepPixels)));
    let pairs = (0..5).flat_map(|_| [insert.clone(), remove.clone()]);
    let pairs: Vec<Op> = pairs.collect();
    assert_eq!(steps(pairs.clone()), Ok(()));
    assert_eq!(
        steps(pairs.into_iter().chain([moved.clone()]).collect()),
        refused
    );
    assert_eq!(steps(vec![moved.clone(); 10]), Ok(()));
    assert_eq!(steps(vec![moved; 11]), refused);
    // Another edit of a frame does not depend on their number.
    let duration = Op::SetFrameDuration {
        frame: 65_533,
        duration: 5,
    };
    assert_eq!(steps(vec![duration; 1000]), Ok(()));
}

/// Edits of frames in the longest film are far from the limit, and the recorder counts them
/// as the replay does.
#[test]
fn frame_edits_in_a_long_film_are_steps() {
    let mut doc = long_film(65_534);
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    let mut work = Vec::new();
    let mut record = |doc: &mut Document| {
        recorder.record(doc, &info, Source::Tool, "").unwrap();
        work.push(recorder.work);
    };
    doc.add_frame(3).unwrap();
    record(&mut doc);
    doc.move_frame(65_534, 0).unwrap();
    record(&mut doc);
    doc.remove_frame(7).unwrap();
    record(&mut doc);
    assert_eq!(work, [4096, 2 * 4096, 3 * 4096]);
    recorder.save(&mut doc, &mut info).unwrap();
    let log = info.history.as_ref().unwrap();
    assert_eq!(log.last_step(), Ok(3));
    log.verify(&doc, &info).unwrap();
}

/// A step can add a million images. Each costs the same, however many came before it.
#[test]
fn added_images_are_counted_once() {
    let r = Script::new(&Document::new(1, 1).unwrap());
    let images = |count: u32| {
        let pixels = Image::from_bytes(PixelFormat::Rgba, 1, 1, vec![0; 4]).unwrap();
        let image = |i| Op::AddImage {
            image: ImageId::new(100 + i),
            pixels: pixels.clone(),
        };
        let edits = (0..count).map(image).collect();
        IMAGES_COUNTED.set(0);
        let error = crafted(&r, edits).unwrap_err().reason;
        assert_eq!(error, malformed("a step adds an image that no cel shows"));
        IMAGES_COUNTED.get()
    };
    let (few, many) = (images(100), images(1000));
    assert!(many <= 10 * few + 10, "{few} and {many}");
}

/// The names that a recorder keeps for its undo steps take no more than the entries of those
/// steps, which hold every color with its name.
#[test]
fn a_recorder_keeps_names_packed() {
    let colors = (0..=255).map(|i| Rgba8::opaque(i, 0, 0)).collect();
    let mut doc = Document::with_palette(4, 4, Palette::new(colors).unwrap(), None).unwrap();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    let mut record = |doc: &mut Document, info: &Info| {
        recorder.record(doc, info, Source::Script, "").unwrap();
        recorder.names_held()
    };
    let mut held = 0;
    for i in 0..100 {
        info.color_names = vec![None; 256];
        info.color_names[255] = Some(format!("color {i}"));
        held = record(&mut doc, &info);
    }
    // 5 bytes for each color.
    assert!(held <= 100 * (256 * 5 + 64), "{held}");
}

/// What each edit counts, in a document with two layers and one cel of 4x3 pixels.
#[test]
fn work_counts_pixels_layers_and_cels() {
    let r = setup();
    let mut log = r.log.clone();
    log.append(&r.entries).unwrap();
    let mut replay = log.replay().unwrap();
    for _ in 0..r.entries.len() {
        replay.advance().unwrap();
    }
    let work = |edit: Op| replay.state.work(&edit, &Added::default());
    let image = ImageId::new(3);
    let base = 1 + 2 * 16 + 2;
    let delta = vec![0; 6];
    let rect = rect(0, 0, 3, 2);
    assert_eq!(work(Op::Pixels { image, rect, delta }), base + 6);
    let resize = Op::ResizeImage {
        image,
        x: 0,
        y: 0,
        width: 5,
        height: 5,
    };
    assert_eq!(work(resize), base + 12 + 25);
    let pixels = Image::from_bytes(PixelFormat::Rgba, 1, 7, vec![0; 28]).unwrap();
    assert_eq!(work(Op::AddImage { image, pixels }), base + 7);
    assert_eq!(work(Op::RemoveCel { cel: 4 }), base);
    assert_eq!(work(Op::RemoveFrame { index: 0 }), base + 14);
    let palette = |colors| Op::SetPalette {
        id: 1,
        name: String::new(),
        palette: palette(colors),
        color_names: Vec::new(),
    };
    // Only a palette with fewer colors or another transparent index needs a look at the
    // pixels.
    assert_eq!((work(palette(6)), work(palette(5))), (base, base + 12));
    let header = |transparent| Edit::header(PixelFormat::Indexed, transparent, &r.info).0;
    assert_eq!(
        (work(header(Some(0))), work(header(None))),
        (base, base + 12)
    );
}

/// A palette edit also looks at images that the step added and no cel shows yet.
#[test]
fn a_palette_covers_images_that_are_not_shown_yet() {
    let mut r = Script::new(&Document::with_palette(8, 8, palette(6), Some(0)).unwrap());
    let (ink, _) = r.step(|d| {
        d.add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap()
    });
    let image = ImageId::new(50);
    let cel = CelData::new(51, image, 0, 0);
    let edits = |colors| {
        vec![
            Op::AddImage {
                image,
                pixels: Image::from_bytes(PixelFormat::Indexed, 1, 1, vec![5]).unwrap(),
            },
            Op::SetPalette {
                id: r.doc.model().palette_id,
                name: String::new(),
                palette: palette(colors),
                color_names: Vec::new(),
            },
            Op::SetCel {
                layer: ink,
                frame: 0,
                cel,
            },
        ]
    };
    assert!(crafted(&r, edits(6)).is_ok());
    let error = crafted(&r, edits(2)).unwrap_err().reason;
    let expected = DocumentError::IndexOutOfPalette {
        index: 5,
        colors: 2,
    };
    assert_eq!(error, HistoryFault::from(expected));
}

/// A file whose log is at the cap for chunks still takes an edit without a record, and one
/// above the cap is not read. Empty signatures are the cheapest way to get there.
#[test]
fn a_log_at_the_chunk_cap_can_be_written_again() {
    let mut r = setup();
    r.save();
    let mut limits = LIMITS;
    limits.kept_chunks = 10;
    let low = LowCaps::set(Caps { chunks: 10, ..CAPS });
    let options = crate::octo::ReadOptions { allow_draft: true };
    let signature = Arc::new(OutChunk::stored(HSIG, Vec::new()).unwrap());
    // How many chunks the log has, and how many it has after an edit that nobody recorded:
    // those and the gap, or a new log. The unknown chunk counts too.
    let base = r.log.chunks.len();
    let file = |doc: &Document, len: usize, limits| {
        let mut info = r.info.clone();
        info.unknown_chunks = vec![(*b"tESt", vec![1])];
        let mut log = r.log.clone();
        log.chunks.resize(len, signature.clone());
        info.history = Some(log);
        write::write_within(doc, &info, limits, false)
    };
    let mut doc = r.doc.clone();
    doc.set_opacity(INK, 9).unwrap();
    let added = {
        let bytes = file(&doc, base, &LIMITS).unwrap();
        let (_, info) = super::super::read::read_within(&bytes, &options, &LIMITS).unwrap();
        info.history.unwrap().chunks.len() - base
    };
    let mut lens = Vec::new();
    for len in [9 - added, 10 - added, 9] {
        let bytes = file(&doc, len, &limits).unwrap();
        let (doc, info) = super::super::read::read_within(&bytes, &options, &limits).unwrap();
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).unwrap();
        lens.push(log.chunks.len());
    }
    assert_eq!(lens[0], 9);
    assert!(lens[1] < 9 && lens[1] == lens[2], "{lens:?}");

    // A writer without the cap.
    drop(low);
    let read = |bytes: &[u8]| super::super::read::read_within(bytes, &options, &limits).err();
    assert_eq!(read(&file(&r.doc, 9, &LIMITS).unwrap()), None);
    let error = Some(OctoError::Limit(Limit::Chunks));
    assert_eq!(read(&file(&r.doc, 10, &LIMITS).unwrap()), error);
}

/// Records after every edit of a document with one layer, and returns what the log holds.
fn recorded(play: impl FnOnce(&mut Document, &mut dyn FnMut(&mut Document))) -> Log {
    let mut doc = Document::with_palette(8, 8, palette(9), Some(0)).unwrap();
    doc.add_layer("ink", Place::Top, PixelFormat::Indexed)
        .unwrap();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    play(&mut doc, &mut |doc| {
        recorder.record(doc, &info, Source::Tool, "pencil").unwrap();
    });
    recorder.save(&mut doc, &mut info).unwrap();
    let log = info.history.unwrap();
    info.history = None;
    log.verify(&doc, &info).unwrap();
    log
}

fn draw(doc: &mut Document, width: u32, color: u8) {
    let layer = doc.roots()[0];
    let pixels = vec![color; width as usize];
    doc.write_indexed(layer, 0, rect(0, 0, width, 1), &pixels, None)
        .unwrap();
}

/// Returns the kinds of the entries that `play` leaves in a log under these caps: `s`tep,
/// `u`ndo step, `-` undo, `+` redo, `g`ap, `k`eyframe. Sessions and checkpoints are left out.
fn kinds(caps: Caps, play: impl Fn(&mut Document, &mut dyn FnMut(&mut Document))) -> String {
    let _caps = LowCaps::set(caps);
    let log = recorded(play);
    let mut replay = log.replay().unwrap();
    let mut kinds = String::new();
    while let Some(event) = replay.advance().unwrap() {
        kinds.push(match event {
            Event::Step {
                source: Source::Undo,
                ..
            } => 'u',
            Event::Step { .. } => 's',
            Event::Undo { .. } => '-',
            Event::Redo { .. } => '+',
            Event::Gap { .. } => 'g',
            Event::Keyframe { .. } => 'k',
            _ => continue,
        });
    }
    kinds
}

/// A replay drops the oldest steps above the limit of undo data. The document still undoes
/// them, and the log then says so with a step.
#[test]
fn an_undo_that_a_replay_cannot_do_is_a_step() {
    let steps = |doc: &mut Document, record: &mut dyn FnMut(&mut Document)| {
        for color in 1..4 {
            draw(doc, 8, color);
            record(doc);
        }
        for _ in 0..3 {
            doc.undo().unwrap();
            record(doc);
        }
    };
    assert_eq!(kinds(CAPS, steps), "sss---");
    let caps = Caps { undo: 500, ..CAPS };
    assert_eq!(kinds(caps, steps), "sss--u");
}

/// A step above a limit is a gap, and so is an undo of it. The steps around it stay.
#[test]
fn a_step_above_a_limit_is_a_gap() {
    let steps = |doc: &mut Document, record: &mut dyn FnMut(&mut Document)| {
        draw(doc, 1, 1);
        record(doc);
        let layer = doc.roots()[0];
        doc.step(|doc| {
            for y in 0..8 {
                doc.write_indexed(layer, 0, rect(0, y, 1, 1), &[2], None)?;
                doc.set_opacity(layer, y as u8)?;
            }
            Ok::<_, DocumentError>(())
        })
        .unwrap();
        record(doc);
        draw(doc, 1, 3);
        record(doc);
    };
    assert_eq!(kinds(CAPS, steps), "sss");
    let caps = Caps { work: 100, ..CAPS };
    assert_eq!(kinds(caps, steps), "sgs");
    let caps = Caps {
        segment: 160,
        ..CAPS
    };
    assert_eq!(kinds(caps, steps), "sgs");
}

/// Entries go into a new segment once there are enough of them, without a save.
#[test]
fn long_sessions_have_several_segments() {
    let steps = |doc: &mut Document, record: &mut dyn FnMut(&mut Document)| {
        for i in 0..100 {
            draw(doc, 1 + i % 8, 1 + (i % 7) as u8);
            record(doc);
        }
    };
    let segments = |caps| {
        let _caps = LowCaps::set(caps);
        recorded(steps).segments().count()
    };
    assert_eq!(segments(CAPS), 1);
    let caps = Caps { flush: 500, ..CAPS };
    assert!((8..20).contains(&segments(caps)), "{}", segments(caps));
}

/// A save adds a keyframe once the segments since the last one are longer than the distance,
/// or take more work than a step may.
#[test]
fn keyframes_follow_the_length_of_a_log() {
    let steps = |doc: &mut Document, record: &mut dyn FnMut(&mut Document)| {
        for color in 1..9 {
            draw(doc, 8, color);
            record(doc);
        }
    };
    assert_eq!(kinds(CAPS, steps), "ssssssss");
    let near = Caps {
        keyframe_distance: 200,
        ..CAPS
    };
    assert_eq!(kinds(near, steps), "ssssssssk");
    let busy = Caps { work: 100, ..CAPS };
    assert_eq!(kinds(busy, steps), "ssssssssk");
}

/// An action of the user.
type Act = fn(&mut Document, &mut Info);

/// Actions with every kind of step, on a document from [`setup`]. A recorder runs after each,
/// or after several together.
const ACTS: [Act; 16] = [
    |doc, _| {
        doc.write_indexed(INK, 0, rect(0, 0, 9, 8), &[2; 72], None)
            .unwrap();
    },
    |doc, info| {
        doc.set_palette(palette(8)).unwrap();
        info.color_names = vec![Some("paper".to_owned()), None, Some("ink".to_owned())];
    },
    |doc, _| {
        doc.undo().unwrap();
        doc.undo().unwrap();
    },
    |doc, info| {
        doc.redo().unwrap();
        info.name = "drawing".to_owned();
    },
    |doc, _| doc.crop_cel(INK, 0).map(drop).unwrap(),
    |doc, _| {
        doc.step(|doc| {
            doc.write_indexed(INK, 0, rect(0, 0, 12, 1), &[3; 12], None)?;
            doc.write_indexed(INK, 0, rect(0, 9, 12, 1), &[0; 12], None)?;
            doc.crop_cel(INK, 0)?;
            doc.write_indexed(INK, 0, rect(0, 9, 12, 1), &[4; 12], None)
        })
        .map(drop)
        .unwrap();
    },
    |doc, _| doc.add_frame(1).map(drop).unwrap(),
    |doc, _| {
        doc.write_indexed(INK, 1, rect(2, 2, 3, 3), &[1; 9], None)
            .unwrap();
    },
    |doc, _| doc.move_layer(INK, Place::Inside(GROUP)).map(drop).unwrap(),
    |doc, _| doc.remove_layer(GROUP).map(drop).unwrap(),
    |doc, _| {
        doc.undo().unwrap();
    },
    |doc, _| doc.set_opacity(GROUP, 90).map(drop).unwrap(),
    |doc, _| doc.remove_frame(0).map(drop).unwrap(),
    |doc, _| {
        for _ in 0..3 {
            doc.undo().unwrap();
        }
    },
    |doc, _| {
        for _ in 0..2 {
            doc.redo().unwrap();
        }
    },
    |doc, _| {
        let layer = doc
            .add_layer("light", Place::Top, PixelFormat::Rgba)
            .unwrap();
        doc.write_rgba(layer, 0, rect(1, 1, 2, 2), &[200; 16], None)
            .unwrap();
    },
];

/// Returns copies of the document at each of its undo and redo steps.
fn timeline(doc: &Document) -> Vec<Document> {
    let mut doc = doc.clone();
    while doc.can_undo() {
        doc.undo().unwrap();
    }
    let mut states = vec![doc.clone()];
    while doc.can_redo() {
        doc.redo().unwrap();
        states.push(doc.clone());
    }
    states
}

fn is_memory(result: Result<(), OctoError>) -> bool {
    match result {
        Ok(()) => false,
        Err(error) => {
            assert!(error.is_out_of_memory(), "{error:?}");
            true
        }
    }
}

fn read_draft(bytes: &[u8]) -> Result<(Document, Info), OctoError> {
    let options = crate::octo::ReadOptions { allow_draft: true };
    crate::octo::read(bytes, &options).map(OctoFile::into_parts)
}

/// Runs the actions with a recorder that runs after each `every` of them, and checks that
/// they are all in the log. `run` calls the recorder, with or without enough memory.
fn record_acts(
    every: usize,
    alone: bool,
    mut run: impl FnMut(&mut dyn FnMut() -> Result<(), OctoError>),
) -> Log {
    let Script { mut doc, .. } = setup();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    for (at, act) in ACTS.iter().enumerate() {
        act(&mut doc, &mut info);
        if at % every < every - 1 {
            continue;
        }
        let states = timeline(&doc);
        let undos = (doc.history().undo_len(), doc.can_redo());
        run(&mut || {
            let before = doc.clone();
            let result = match at % 3 {
                0 => recorder.save(&mut doc, &mut info),
                _ if alone => recorder.record_document(&mut doc, Source::Tool, "pencil"),
                _ => recorder.record(&mut doc, &info, Source::Tool, "pencil"),
            };
            assert_eq!(doc, before);
            assert_eq!((doc.history().undo_len(), doc.can_redo()), undos);
            result
        });
        assert_eq!(timeline(&doc), states);
        if at % 3 == 0 {
            // The file ends at the document, whatever the log misses.
            info.history = Some(recorder.log.clone());
            let bytes = crate::octo::write(&doc, &info).unwrap();
            let (doc, info) = read_draft(&bytes).unwrap();
            info.history.as_ref().unwrap().verify(&doc, &info).unwrap();
        }
    }
    recorder.save(&mut doc, &mut info).unwrap();
    let status = recorder.status();
    assert_eq!((status.gaps, status.restarts, status.lost), (0, 0, false));
    let log = info.history.take().unwrap();
    log.verify(&doc, &info).unwrap();
    log
}

/// Returns the steps, undos and redos of a log, which must hold no gap.
fn moves(log: &Log) -> Vec<Event> {
    let mut replay = log.replay().unwrap();
    let mut moves = Vec::new();
    while let Some(event) = replay.advance().unwrap() {
        match event {
            Event::Gap { .. } => panic!("a gap"),
            Event::Step { .. } | Event::Undo { .. } | Event::Redo { .. } => moves.push(event),
            _ => {}
        }
    }
    moves
}

/// When any one allocation of the recorder fails, the document and its undo steps stay, and
/// the next call records everything that is missing.
#[test]
fn a_recorder_without_memory_for_a_moment_loses_nothing() {
    for (every, alone) in [(1, false), (4, false), (1, true), (4, true)] {
        let expected = moves(&record_acts(every, alone, |record| record().unwrap()));
        for count in 0.. {
            let left = std::cell::Cell::new(count);
            let failed = std::cell::Cell::new(false);
            let log = record_acts(every, alone, |record| {
                if !failed.get() {
                    let mut works = 0;
                    failed.set(is_memory(failing::after(left.get(), true, || {
                        let result = record();
                        works = left.get() - failing::left();
                        result
                    })));
                    left.set(left.get() - works);
                }
                record().unwrap();
            });
            assert_eq!(moves(&log), expected, "allocation {count}");
            if !failed.get() && left.get() > 0 {
                break;
            }
        }
    }
}

/// The same when memory stays short, and grows by one allocation from call to call.
#[test]
fn a_recorder_goes_on_once_there_is_enough_memory() {
    for (every, alone) in [(1, false), (4, false), (1, true), (4, true)] {
        let expected = moves(&record_acts(every, alone, |record| record().unwrap()));
        let log = record_acts(every, alone, |record| {
            let mut count = 0;
            while is_memory(failing::after(count, false, &mut *record)) {
                count += 1;
            }
            // Without the info, a redo alone allocates nothing that can fail.
            assert!(count > 0 || alone);
        });
        assert_eq!(moves(&log), expected);
    }
}

/// Without the info, a smaller palette cuts the color names in the log, and undo and redo of
/// it are one entry each, which bring the names back and cut them again.
#[test]
fn undo_brings_back_color_names_without_the_info() {
    let named = |names: &[&str]| -> Vec<Option<String>> {
        names.iter().map(|name| Some((*name).to_owned())).collect()
    };
    for together in [false, true] {
        let mut doc = Document::with_palette(8, 8, palette(6), Some(0)).unwrap();
        let mut info = Info {
            color_names: named(&["a", "b", "c", "d"]),
            ..Info::default()
        };
        let all = info.color_names.clone();
        let mut recorder = Recorder::new(&doc, &info).unwrap();
        let mut record = |doc: &mut Document, colors: &[&str]| {
            recorder.record_document(doc, Source::Tool, "pen").unwrap();
            assert_eq!(recorder.known().color_names, named(colors));
        };
        doc.set_palette(palette(2)).unwrap();
        if !together {
            record(&mut doc, &["a", "b"]);
        }
        doc.set_transparent_index(None).unwrap();
        record(&mut doc, &["a", "b"]);
        doc.undo().unwrap();
        doc.undo().unwrap();
        record(&mut doc, &["a", "b", "c", "d"]);
        doc.redo().unwrap();
        record(&mut doc, &["a", "b"]);
        doc.undo().unwrap();
        record(&mut doc, &["a", "b", "c", "d"]);
        // The names of the caller change between the saves. Only the save sees it.
        info.name = "day".to_owned();
        doc.add_frame(1).unwrap();
        record(&mut doc, &["a", "b", "c", "d"]);
        recorder.save(&mut doc, &mut info).unwrap();
        assert_eq!(info.color_names, all);
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).unwrap();
        let mut replay = log.replay().unwrap();
        let mut kinds = String::new();
        while let Some(event) = replay.advance().unwrap() {
            kinds.push(match event {
                Event::Step { .. } => 's',
                Event::Undo { .. } => '-',
                Event::Redo { .. } => '+',
                Event::Session(_) | Event::Checkpoint { .. } => continue,
                event => panic!("{event:?}"),
            });
        }
        assert_eq!(kinds, "ss--+-ss");
    }
}

/// The status counts gaps and full logs, and says when the place in the log is lost, also
/// when any one allocation fails on the way.
#[test]
fn the_status_tells_what_is_missing() {
    let marks = |caps: Caps, once: bool| {
        let _caps = LowCaps::set(caps);
        let mut lost = 0;
        for count in 0.. {
            let mut doc = Document::with_palette(8, 8, palette(9), Some(0)).unwrap();
            doc.add_layer("ink", Place::Top, PixelFormat::Indexed)
                .unwrap();
            let mut info = Info::default();
            let mut recorder = Recorder::new(&doc, &info).unwrap();
            for color in 1..5 {
                draw(&mut doc, 8, color);
                recorder
                    .record_document(&mut doc, Source::Tool, "pencil")
                    .unwrap();
            }
            let status = recorder.status();
            assert_eq!((status.gaps, status.restarts, status.lost), (0, 0, false));
            // The document forgets a step before anybody recorded it.
            draw(&mut doc, 8, 5);
            doc.clear_history();
            let first = failing::after(count, once, || {
                recorder.record_document(&mut doc, Source::Tool, "pencil")
            });
            let failed = is_memory(first);
            // An allocation can also fail before the recorder sees that the step is gone.
            assert!(failed || !recorder.status().lost, "allocation {count}");
            lost += usize::from(recorder.status().lost);
            draw(&mut doc, 8, 6);
            recorder
                .record_document(&mut doc, Source::Tool, "pencil")
                .unwrap();
            recorder.save(&mut doc, &mut info).unwrap();
            let log = info.history.as_ref().unwrap();
            log.verify(&doc, &info).unwrap();
            let status = recorder.status();
            assert!(!status.lost);
            let step = |entry: &Entry| matches!(entry, Entry::Step(_));
            let gap = |entry: &Entry| matches!(entry, Entry::Gap(_));
            let entries: Vec<Entry> = log
                .segments()
                .flat_map(|segment| segment.unwrap().entries().collect::<Vec<_>>())
                .map(Result::unwrap)
                .collect();
            let gaps = entries.iter().filter(|entry| gap(entry)).count();
            let steps = entries.iter().filter(|entry| step(entry)).count();
            if status.restarts == 0 {
                assert_eq!((gaps, status.gaps), (1, 1), "allocation {count}");
                assert_eq!(steps, 4 + usize::from(!failed));
            } else {
                // Everything from before is gone.
                assert_eq!(status.restarts, 1);
                assert!(steps <= 1);
                assert!(gaps as u64 <= status.gaps);
            }
            if !failed {
                assert!(lost > 0);
                return status.restarts;
            }
        }
        unreachable!()
    };
    for once in [true, false] {
        assert_eq!(marks(CAPS, once), 0);
        // The log has room for the four steps and not for another keyframe.
        assert_eq!(marks(Caps { chunks: 3, ..CAPS }, once), 1);
    }
}

/// Names that no file can hold stop a save, and once they are fixed the next one has every
/// step.
#[test]
fn a_save_with_a_name_too_long_keeps_its_place() {
    let long = || "x".repeat(MAX_NAME + 1);
    type Break = fn(&mut Info, String);
    let breaks: [Break; 3] = [
        |info, long| info.name = long,
        |info, long| info.palette_name = long,
        |info, long| info.color_names = vec![None, Some(long)],
    ];
    for spoil in breaks {
        let mut doc = Document::with_palette(8, 8, palette(6), Some(0)).unwrap();
        doc.add_layer("ink", Place::Top, PixelFormat::Indexed)
            .unwrap();
        let mut info = Info::default();
        let mut recorder = Recorder::new(&doc, &info).unwrap();
        let stroke = |doc: &mut Document, recorder: &mut Recorder, color| {
            draw(doc, 8, color);
            recorder
                .record_document(doc, Source::Tool, "pencil")
                .unwrap();
        };
        stroke(&mut doc, &mut recorder, 1);
        stroke(&mut doc, &mut recorder, 2);
        spoil(&mut info, long());
        let error = recorder.save(&mut doc, &mut info);
        assert_eq!(error, Err(OctoError::Limit(Limit::Name)));
        assert!(info.history.is_some());
        assert!(!recorder.status().lost);
        stroke(&mut doc, &mut recorder, 3);
        stroke(&mut doc, &mut recorder, 4);
        info.name.clear();
        info.palette_name.clear();
        // The longest name that fits, and one past the colors, which no file has.
        info.color_names = vec![Some("x".repeat(MAX_NAME)); 6];
        info.color_names.push(Some(long()));
        recorder.save(&mut doc, &mut info).unwrap();
        let log = info.history.as_ref().unwrap();
        log.verify(&doc, &info).unwrap();
        // The four strokes and the names.
        assert_eq!(log.last_step().unwrap(), 5);
        let status = recorder.status();
        assert_eq!((status.gaps, status.restarts, status.lost), (0, 0, false));
    }
}

/// The names of the info and the layers count together.
#[test]
fn a_save_with_too_many_names_keeps_its_place() {
    let mut doc = Document::new(8, 8).unwrap();
    let group = doc.add_group("a", Place::Top).unwrap();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    doc.rename_layer(group, &"x".repeat(MAX_STRINGS)).unwrap();
    info.name = "x".to_owned();
    let error = recorder.save(&mut doc, &mut info);
    assert_eq!(error, Err(OctoError::Limit(Limit::Strings)));
    doc.undo().unwrap();
    recorder.save(&mut doc, &mut info).unwrap();
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
    let status = recorder.status();
    assert_eq!((status.gaps, status.restarts, status.lost), (0, 0, false));
}

/// Writing, reading, checking and replaying a file with history stop with a typed error when
/// any allocation fails, and a replay gets back on its way.
#[test]
fn files_with_history_without_memory_are_errors() {
    let low = LowCaps::set(Caps {
        keyframe_distance: 200,
        ..CAPS
    });
    let log = record_acts(1, false, |record| record().unwrap());
    drop(low);
    let (mut doc, mut info) = run(&log).unwrap();
    info.history = Some(log);
    // The second file gets a gap.
    for recorded in [true, false] {
        if !recorded {
            doc.set_frame_duration(0, 70).unwrap();
        }
        let expected = crate::octo::write(&doc, &info).unwrap();
        let (_, known) = read_draft(&expected).unwrap();
        let log = known.history.as_ref().unwrap();
        let gaps = log.segments().count() - info.history.as_ref().unwrap().segments().count();
        assert_eq!(gaps, usize::from(!recorded));
        for once in [true, false] {
            for count in 0.. {
                let result = failing::after(count, once, || crate::octo::write(&doc, &info));
                match result {
                    Ok(bytes) => {
                        assert_eq!(bytes, expected);
                        break;
                    }
                    Err(error) => assert!(error.is_out_of_memory(), "{error:?}"),
                }
            }
            for count in 0.. {
                match failing::after(count, once, || read_draft(&expected)) {
                    Ok((read, info)) => {
                        assert_eq!((&read, &info), (&doc, &known));
                        break;
                    }
                    Err(error) => assert!(error.is_out_of_memory(), "{error:?}"),
                }
            }
            for count in 0.. {
                match failing::after(count, once, || log.verify(&doc, &known)) {
                    Ok(()) => break,
                    Err(error) => assert!(is_memory_fault(&error), "{error:?}"),
                }
            }
            for count in 0.. {
                let mut replay = log.replay().unwrap();
                let result = failing::after(count, once, || {
                    while replay.advance()?.is_some() {}
                    Ok::<_, HistoryError>(())
                });
                if let Err(error) = &result {
                    assert!(is_memory_fault(error), "{error:?}");
                    replay.seek(u64::MAX).unwrap();
                }
                assert_eq!(replay.document(), &doc);
                if result.is_ok() {
                    break;
                }
            }
        }
    }
}

fn is_memory_fault(error: &HistoryError) -> bool {
    matches!(&error.reason, HistoryFault::Invalid(error) if error.is_out_of_memory())
}

/// Whatever the recorder knows or misses, it writes the file that `octo::write` does. It takes
/// the short way only when its log is saved and ends at the document.
#[test]
fn a_recorder_writes_the_same_file_in_every_state() {
    let check = |recorder: &Recorder, doc: &Document, info: &Info, saved: bool| {
        assert_eq!(recorder.has_saved(doc, info), saved);
        let bytes = recorder.write(doc, info).unwrap();
        assert_eq!(bytes, crate::octo::write(doc, info).unwrap());
        let (read, read_info) = read_draft(&bytes).unwrap();
        if let Some(log) = &read_info.history {
            log.verify(&read, &read_info).unwrap();
        }
        for once in [true, false] {
            for count in 0.. {
                match failing::after(count, once, || recorder.write(doc, info)) {
                    Ok(again) => {
                        assert_eq!(again, bytes);
                        break;
                    }
                    Err(error) => assert!(error.is_out_of_memory(), "{error:?}"),
                }
            }
        }
    };
    let record = |recorder: &mut Recorder, doc: &mut Document, info: &Info| {
        recorder.record(doc, info, Source::Tool, "pencil").unwrap();
    };
    let mut doc = Document::with_palette(8, 8, palette(9), Some(0)).unwrap();
    let layer = doc.add_layer("ink", Place::Top, PixelFormat::Indexed);
    layer.unwrap();
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    // Nothing is saved yet.
    check(&recorder, &doc, &info, false);
    recorder.save(&mut doc, &mut info).unwrap();
    check(&recorder, &doc, &info, true);
    draw(&mut doc, 8, 1);
    check(&recorder, &doc, &info, false);
    record(&mut recorder, &mut doc, &info);
    check(&recorder, &doc, &info, false);
    recorder.save(&mut doc, &mut info).unwrap();
    check(&recorder, &doc, &info, true);

    // The info changes: what the log records, what it does not, and the log itself.
    info.name = "day".to_owned();
    check(&recorder, &doc, &info, false);
    info.name.clear();
    info.color_names = vec![None, Some("ink".to_owned())];
    check(&recorder, &doc, &info, false);
    // Names without a color are not in a file.
    info.color_names = vec![None; 20];
    info.meta.insert("k".to_owned(), "v".to_owned());
    check(&recorder, &doc, &info, true);
    let log = info.history.take();
    check(&recorder, &doc, &info, false);
    let mut other = Recorder::new(&doc, &info).unwrap();
    other.save(&mut doc, &mut info).unwrap();
    check(&recorder, &doc, &info, false);
    info.history = log;

    // The document changes behind its back, and comes back to the same state.
    let saved = doc.clone();
    draw(&mut doc, 8, 2);
    check(&recorder, &doc, &info, false);
    doc.undo().unwrap();
    check(&recorder, &doc, &info, true);
    doc.set_history_limit(0);
    doc.clear_history();
    check(&recorder, &doc, &info, true);
    doc.set_frame_duration(0, 70).unwrap();
    check(&recorder, &doc, &info, false);
    doc = saved;
    doc.begin_step();
    draw(&mut doc, 8, 3);
    check(&recorder, &doc, &info, false);
    doc.cancel_step().unwrap();
    check(&recorder, &doc, &info, true);

    // Behind: the call without memory did not get the step into the log.
    draw(&mut doc, 8, 4);
    let error = failing::after(0, true, || {
        recorder.record(&mut doc, &info, Source::Tool, "pencil")
    });
    assert!(is_memory(error) && !recorder.status().lost);
    check(&recorder, &doc, &info, false);
    let error = failing::after(0, false, || recorder.save(&mut doc, &mut info));
    assert!(is_memory(error));
    check(&recorder, &doc, &info, false);

    // A save that stops anywhere, also between the checkpoint and the segment with it.
    for count in 0.. {
        let (mut recorder, mut info) = (recorder.clone(), info.clone());
        let result = failing::after(count, false, || recorder.save(&mut doc, &mut info));
        let saved = !is_memory(result);
        info.history = Some(recorder.log.clone());
        assert!(!saved || recorder.has_saved(&doc, &info));
        let bytes = recorder.write(&doc, &info).unwrap();
        assert_eq!(bytes, crate::octo::write(&doc, &info).unwrap());
        if saved {
            break;
        }
    }

    // Lost, and then a gap.
    doc.clear_history();
    draw(&mut doc, 8, 5);
    doc.clear_history();
    for count in 0.. {
        let mut recorder = recorder.clone();
        let error = failing::after(count, false, || {
            recorder.record(&mut doc, &info, Source::Tool, "pencil")
        });
        assert!(is_memory(error));
        if recorder.status().lost {
            check(&recorder, &doc, &info, false);
            break;
        }
    }
    record(&mut recorder, &mut doc, &info);
    assert_eq!(recorder.status().gaps, 1);
    check(&recorder, &doc, &info, false);
    recorder.save(&mut doc, &mut info).unwrap();
    check(&recorder, &doc, &info, true);

    // A full log starts over.
    let _caps = LowCaps::set(Caps {
        chunks: recorder.log.chunks.len(),
        ..CAPS
    });
    draw(&mut doc, 8, 6);
    recorder.save(&mut doc, &mut info).unwrap();
    assert_eq!(recorder.status().restarts, 1);
    check(&recorder, &doc, &info, true);
    // The first segment after that goes on from the hash that came with the keyframe.
    draw(&mut doc, 8, 7);
    record(&mut recorder, &mut doc, &info);
    recorder.save(&mut doc, &mut info).unwrap();
    check(&recorder, &doc, &info, true);
    // Unknown chunks count together with those of the log, so one more leaves it no room.
    let _caps = LowCaps::set(Caps {
        chunks: recorder.log.chunks.len(),
        ..CAPS
    });
    info.unknown_chunks.push((*b"teSt", Vec::new()));
    check(&recorder, &doc, &info, true);
}

/// The hash that comes with a new log is the one of its keyframe, also in several parts.
#[test]
fn a_new_log_knows_its_hash() {
    let doc = Document::new(8, 8).unwrap();
    let info = Info::default();
    let (log, hash) = Log::new(&doc, &info).unwrap();
    assert_eq!(hash, log.tail().unwrap().hash);
    let mut hash = Sha256::new();
    let parts = build_keyframe(&doc, &info, 7, Margins::Kept, 1, |raw| hash.update(raw)).unwrap();
    assert!(parts.len() > 2);
    assert_eq!(parts, keyframe(&doc, &info, 7, Margins::Kept, 1).unwrap());
    let hash: Hash = hash.finalize().into();
    assert_eq!(hash, Log { chunks: parts }.tail().unwrap().hash);
}

/// Plays steps (`s`), undos (`-`), redos (`+`) and calls of `record` (`r`) on a document with
/// `before` steps. Returns the gaps and the steps in the log.
fn forgetful(before: usize, acts: &str) -> (u64, u64) {
    let mut doc = Document::new(4, 4).unwrap();
    let step = |doc: &mut Document| {
        doc.add_group("a", Place::Top).unwrap();
    };
    (0..before).for_each(|_| step(&mut doc));
    let mut info = Info::default();
    let mut recorder = Recorder::new(&doc, &info).unwrap();
    for act in acts.chars() {
        match act {
            's' => step(&mut doc),
            '-' => drop(doc.undo().unwrap()),
            '+' => drop(doc.redo().unwrap()),
            _ => recorder
                .record(&mut doc, &info, Source::Script, "")
                .unwrap(),
        }
    }
    recorder.save(&mut doc, &mut info).unwrap();
    let log = info.history.as_ref().unwrap();
    log.verify(&doc, &info).unwrap();
    (recorder.status().gaps, log.last_step().unwrap())
}

/// The document made steps that nobody recorded, took them back and is before the last
/// step of the log. Its history still has the way there.
#[test]
fn undone_steps_that_nobody_recorded_are_no_gap() {
    // The second step here takes back the one from before the recording.
    assert_eq!(forgetful(1, "sr-s--r"), (0, 2));
    assert_eq!(forgetful(3, "sr-s---r"), (0, 3));
}

proptest! {
    /// However often `record` is forgotten, a document that keeps its undo steps has no gap in
    /// its log. Only one that goes back to before the recording and then another way does.
    #[test]
    fn a_forgotten_record_is_no_gap(
        before in 0..4usize,
        acts in proptest::collection::vec(prop_oneof![
            3 => Just('s'), 4 => Just('-'), 2 => Just('+'), 1 => Just('r'),
        ], 0..40),
    ) {
        let (mut undo, mut redo) = (before, 0);
        let mut played = String::new();
        for act in acts {
            match act {
                // This would leave the line that the log is on.
                's' if undo < before => continue,
                's' => (undo, redo) = (undo + 1, 0),
                '-' if undo > 0 => (undo, redo) = (undo - 1, redo + 1),
                '+' if redo > 0 => (undo, redo) = (undo + 1, redo - 1),
                'r' => {}
                _ => continue,
            }
            played.push(act);
        }
        prop_assert_eq!(forgetful(before, &played).0, 0, "{}", played);
    }
}
