//! Tests that need the document's internals: random edit sequences checked against a
//! reference compositor and the model's rules, and history that runs out of memory.

use std::collections::BTreeSet;

use super::model::Cels;
use super::*;
use crate::history::{Buffer, Edit};
use crate::{BlendMode, Image, Mask, PixelFormat, Span};

/// A xorshift generator, so every run sees the same sequences.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u64) as usize]
    }
}

fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn full(doc: &Document) -> Rect {
    rect(0, 0, doc.width(), doc.height())
}

fn frames(doc: &Document) -> Vec<Vec<u8>> {
    (0..doc.frame_count())
        .map(|f| doc.composite(f, full(doc)).unwrap().as_bytes().to_vec())
        .collect()
}

// A compositor written from spec/octo.md 5.1 to 5.4, one pixel at a time, with its own
// arithmetic in signed integers.

/// `mul255` of 5.1.
fn spec_mul(a: i64, b: i64) -> i64 {
    (a * b + 127) / 255
}

/// `div_round` of 5.1.
fn spec_div(n: i64, d: i64) -> i64 {
    (2 * n + d) / (2 * d)
}

/// `B(d, s)` from the table of 5.3.
fn blend_function(mode: BlendMode, d: i64, s: i64) -> i64 {
    let hard_light = |d: i64, s: i64| {
        if s <= 127 {
            spec_mul(d, 2 * s)
        } else {
            let t = 2 * s - 255;
            d + t - spec_mul(d, t)
        }
    };
    match mode {
        BlendMode::Multiply => spec_mul(d, s),
        BlendMode::Screen => d + s - spec_mul(d, s),
        BlendMode::Overlay => hard_light(s, d),
        BlendMode::Darken => d.min(s),
        BlendMode::Lighten => d.max(s),
        BlendMode::HardLight => hard_light(d, s),
        BlendMode::Difference => (d - s).abs(),
        BlendMode::Exclusion => (255 * (d + s) - 2 * d * s + 127) / 255,
        BlendMode::Addition => (d + s).min(255),
        BlendMode::Subtract => (d - s).max(0),
        _ => s,
    }
}

/// Draws `s` over `d` with an opacity and a mode (5.3 then 5.2). `clip` multiplies the
/// source alpha first (5.4, step 4); 255 outside clipped lists.
fn over(d: &mut [u8; 4], s: [u8; 4], (opacity, mode): (u8, BlendMode), clip: u8) {
    let [d64, s64] = [*d, s].map(|p| p.map(i64::from));
    let sa = spec_mul(s64[3], i64::from(clip));
    let a = spec_mul(sa, i64::from(opacity));
    let mut m = s64;
    for c in 0..3 {
        m[c] =
            ((255 - d64[3]) * s64[c] + d64[3] * blend_function(mode, d64[c], s64[c]) + 127) / 255;
    }
    let out = if a == 0 {
        d64
    } else if a == 255 || d64[3] == 0 {
        [m[0], m[1], m[2], a]
    } else {
        let ws = a * 255;
        let wd = d64[3] * (255 - a);
        let w = ws + wd;
        let c = |i: usize| spec_div(m[i] * ws + d64[i] * wd, w);
        [c(0), c(1), c(2), (w + 127) / 255]
    };
    *d = out.map(|v| u8::try_from(v).unwrap());
}

/// Mixes the backdrop `p` with `q`, what a normal group drew onto it, by `t` (5.4, step 5).
fn mix(p: [u8; 4], q: [u8; 4], t: u8) -> [u8; 4] {
    if t == 255 {
        return q;
    }
    let [p, q] = [p, q].map(|v| v.map(i64::from));
    let t = i64::from(t);
    let (wp, wq) = ((255 - t) * p[3], t * q[3]);
    let w = wp + wq;
    if w < 128 {
        return [0; 4];
    }
    let c = |i: usize| spec_div(wp * p[i] + wq * q[i], w);
    [c(0), c(1), c(2), (w + 127) / 255].map(|v| u8::try_from(v).unwrap())
}

fn cel_pixel(m: &Model, layer: LayerId, frame: usize, x: i64, y: i64) -> Option<([u8; 4], u8)> {
    let (cel, image) = m.pixels(layer)?.cel(frame)?;
    let (lx, ly) = (x - i64::from(cel.x), y - i64::from(cel.y));
    let (w, h) = (i64::from(image.width()), i64::from(image.height()));
    if lx < 0 || ly < 0 || lx >= w || ly >= h {
        return Some(([0; 4], cel.opacity));
    }
    let i = (ly * w + lx) as usize;
    let color = match image.format() {
        PixelFormat::Rgba => {
            let b = &image.bytes()[i * 4..i * 4 + 4];
            [b[0], b[1], b[2], b[3]]
        }
        _ => {
            let index = image.bytes()[i];
            match m.palette.colors().get(usize::from(index)) {
                Some(c) if Some(index) != m.transparent => [c.r, c.g, c.b, c.a],
                _ => [0; 4],
            }
        }
    };
    Some((color, cel.opacity))
}

/// Draws `list` over `d`, clipped to `clip`.
fn reference_list(
    m: &Model,
    list: &[LayerId],
    frame: usize,
    (x, y): (i64, i64),
    d: &mut [u8; 4],
    clip: u8,
) {
    for id in list {
        let layer = &m.layers[id];
        let (opacity, mode) = (layer.props.opacity, layer.props.blend);
        if !layer.props.visible || opacity == 0 {
            continue;
        }
        match &layer.content {
            Content::Group if mode == BlendMode::Normal => {
                let mut q = *d;
                reference_list(m, &layer.children, frame, (x, y), &mut q, clip);
                *d = mix(*d, q, opacity);
            }
            Content::Group => {
                let mut isolated = [0; 4];
                reference_list(m, &layer.children, frame, (x, y), &mut isolated, 255);
                over(d, isolated, (opacity, mode), clip);
            }
            Content::Pixel(_) => {
                let Some((mut base, cel_opacity)) = cel_pixel(m, *id, frame, x, y) else {
                    continue;
                };
                let own = base[3];
                reference_list(m, &layer.children, frame, (x, y), &mut base, own);
                let opacity =
                    u8::try_from(spec_mul(i64::from(opacity), i64::from(cel_opacity))).unwrap();
                over(d, base, (opacity, mode), clip);
            }
        }
    }
}

fn reference_frame(m: &Model, frame: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for y in 0..i64::from(m.height) {
        for x in 0..i64::from(m.width) {
            let mut d = [0; 4];
            reference_list(m, &m.roots, frame, (x, y), &mut d, 255);
            out.extend_from_slice(&d);
        }
    }
    out
}

/// Returns every broken rule of the model.
fn invariants(doc: &Document, ctx: &str) -> Vec<String> {
    let m = doc.model();
    let mut errors = Vec::new();
    if m.frame_keys.len() != m.durations.len() {
        errors.push(format!("{ctx}: frame keys and frames differ in number"));
    }
    let keys: BTreeSet<u64> = (0..m.durations.len())
        .filter_map(|f| doc.frame_key(f))
        .collect();
    if keys.len() != m.durations.len() {
        errors.push(format!("{ctx}: a frame key repeats"));
    }
    let mut ids = BTreeSet::from([m.palette_id]);
    let mut add_id = |id: u32, what: &str, errors: &mut Vec<String>| {
        if !ids.insert(id) || u64::from(id) >= doc.next_id {
            errors.push(format!(
                "{ctx}: {what} id {id} repeats or is not below next id"
            ));
        }
    };
    for (&id, layer) in &m.layers {
        add_id(id.get(), "layer", &mut errors);
        let Content::Pixel(p) = &layer.content else {
            continue;
        };
        for (frame, cel) in p.cels.iter() {
            if frame >= m.durations.len() {
                errors.push(format!(
                    "{ctx}: layer {id} has a cel in missing frame {frame}"
                ));
            }
            add_id(cel.id, "cel", &mut errors);
            if !p.images.contains_key(&cel.image) {
                errors.push(format!("{ctx}: a cel of layer {id} shows a missing image"));
            }
        }
        for (image_id, image) in &p.images {
            add_id(image_id.get(), "image", &mut errors);
            if p.showing(*image_id).next().is_none() {
                errors.push(format!("{ctx}: image {image_id} is shown by no cel"));
            }
            if image.format() != p.format {
                errors.push(format!("{ctx}: image {image_id} has another format"));
            }
            let pixels = i128::from(image.width()) * i128::from(image.height());
            if pixels > MAX_IMAGE_PIXELS {
                errors.push(format!("{ctx}: image {image_id} has {pixels} pixels"));
            }
            let colors = m.palette.colors().len();
            let bad = match image.format() {
                PixelFormat::Indexed => image
                    .bytes()
                    .iter()
                    .any(|&b| usize::from(b) >= colors && Some(b) != m.transparent),
                _ => image
                    .bytes()
                    .chunks(4)
                    .any(|px| px[3] == 0 && px != [0, 0, 0, 0]),
            };
            if bad {
                errors.push(format!("{ctx}: image {image_id} holds a pixel it may not"));
            }
        }
    }
    if !doc.is_step_open() && !doc.touched.is_empty() {
        errors.push(format!("{ctx}: images are still tracked after the step"));
    }
    errors
}

fn covered(changes: &[Change], frame: usize, x: u32, y: u32) -> bool {
    changes.iter().any(|c| match *c {
        Change::Pixels {
            frame: f, rect: r, ..
        } => f == frame && x >= r.x && x - r.x < r.width && y >= r.y && y - r.y < r.height,
        _ => false,
    })
}

/// Checks that changes name every pixel that looks different, inside the canvas, once per
/// layer and frame.
fn check_changes(before: &[Vec<u8>], doc: &Document, changes: &[Change], ctx: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();
    for c in changes {
        let key = match *c {
            Change::Pixels { layer, frame, .. } => format!("pixels {layer} {frame}"),
            other => format!("{other:?}"),
        };
        if !seen.insert(key) {
            errors.push(format!("{ctx}: {c:?} is reported twice"));
        }
    }
    let broad = changes.iter().any(|c| {
        matches!(
            c,
            Change::Frames | Change::Canvas | Change::Layers | Change::Palette | Change::Layer(_)
        )
    });
    if broad {
        return errors;
    }
    for c in changes {
        if let Change::Pixels { rect: r, .. } = *c
            && (r.width == 0
                || r.height == 0
                || u64::from(r.x) + u64::from(r.width) > u64::from(doc.width())
                || u64::from(r.y) + u64::from(r.height) > u64::from(doc.height()))
        {
            errors.push(format!("{ctx}: {c:?} is empty or leaves the canvas"));
        }
    }
    let after = frames(doc);
    if before.len() != after.len() || before.first().map(Vec::len) != after.first().map(Vec::len) {
        errors.push(format!(
            "{ctx}: frames or canvas changed without a broad change"
        ));
        return errors;
    }
    for (frame, (old, new)) in before.iter().zip(&after).enumerate() {
        for (i, (a, b)) in old.chunks(4).zip(new.chunks(4)).enumerate() {
            let (x, y) = (i as u32 % doc.width(), i as u32 / doc.width());
            if a != b && !covered(changes, frame, x, y) {
                errors.push(format!(
                    "{ctx}: frame {frame} ({x}, {y}) changed unreported"
                ));
                return errors;
            }
        }
    }
    errors
}

fn pixel_layers(doc: &Document) -> Vec<LayerId> {
    let m = doc.model();
    m.layers
        .iter()
        .filter(|(_, l)| matches!(l.content, Content::Pixel(_)))
        .map(|(&id, _)| id)
        .collect()
}

fn position_value(rng: &mut Rng) -> i32 {
    match rng.below(10) {
        0 => i32::MIN + rng.below(4) as i32,
        1 => i32::MAX - rng.below(4) as i32,
        2 => rng.below(200_000) as i32 - 100_000,
        _ => rng.below(17) as i32 - 6,
    }
}

enum Outcome {
    Changes(Vec<Change>),
    Id,
    Failed,
}

/// Writes random pixels, sometimes the ones already there, sometimes through a mask.
fn random_write(doc: &mut Document, rng: &mut Rng, layer: LayerId, frame: usize) -> Outcome {
    let (w, h) = (doc.width(), doc.height());
    let (x, y) = (
        rng.below(u64::from(w)) as u32,
        rng.below(u64::from(h)) as u32,
    );
    let width = if rng.chance(5) {
        0
    } else {
        1 + rng.below(u64::from(w - x)).min(3) as u32
    };
    let r = rect(x, y, width, 1 + rng.below(u64::from(h - y)).min(3) as u32);
    if rng.chance(25) {
        return random_spans(doc, rng, layer, frame, r);
    }
    let n = (r.width * r.height) as usize;
    let mask_bytes: Vec<u8> = (0..n).map(|_| u8::from(rng.chance(60))).collect();
    let mask =
        (n > 0 && rng.chance(25)).then(|| Mask::from_bytes(r.width, r.height, mask_bytes).unwrap());
    let format = doc.layer(layer).and_then(Layer::format);
    let colors = doc.palette().colors().len() as u64;
    let empty = doc.transparent_index().unwrap_or(0);
    let same = rng.chance(10) && n > 0;
    let result = match format {
        Some(PixelFormat::Indexed) => {
            let data = match doc.read_indexed(layer, frame, r) {
                Ok(buffer) if same => buffer.pixels().to_vec(),
                _ => (0..n)
                    .map(|_| match rng.below(100) {
                        0..40 => empty,
                        40..42 => 250,
                        _ => rng.below(colors) as u8,
                    })
                    .collect(),
            };
            doc.write_indexed(layer, frame, r, &data, mask.as_ref())
        }
        _ => {
            let data = match doc.read_rgba(layer, frame, r) {
                Ok(buffer) if same => buffer.as_bytes().to_vec(),
                _ => (0..n)
                    .flat_map(|_| {
                        let a = if rng.chance(40) {
                            0
                        } else {
                            rng.pick(&[255, 128, 1])
                        };
                        [rng.below(256) as u8, rng.below(256) as u8, 7, a]
                    })
                    .collect(),
            };
            doc.write_rgba(layer, frame, r, &data, mask.as_ref())
        }
    };
    result.map_or(Outcome::Failed, Outcome::Changes)
}

/// Writes random pixels into spans inside `r`, sometimes the ones already there, and now
/// and then spans that are out of order or reach outside the canvas.
fn random_spans(
    doc: &mut Document,
    rng: &mut Rng,
    layer: LayerId,
    frame: usize,
    r: Rect,
) -> Outcome {
    let mut spans = Vec::new();
    for y in r.y..r.y + r.height {
        let mut x = r.x as i32;
        let end = (r.x + r.width) as i32;
        while x < end && rng.chance(85) {
            let left = x + rng.below(2) as i32;
            let right = (left + rng.below(3) as i32).min(end - 1);
            if left <= right {
                spans.push(Span {
                    y: y as i32,
                    left,
                    right,
                });
            }
            x = right + 2;
        }
    }
    if rng.chance(5) {
        let bad = match rng.below(3) {
            0 => Span {
                y: 0,
                left: -1,
                right: 0,
            },
            1 => Span {
                y: doc.height() as i32,
                left: 0,
                right: 0,
            },
            _ => Span {
                y: 0,
                left: 1,
                right: 0,
            },
        };
        spans.push(bad);
    } else if spans.len() > 1 && rng.chance(5) {
        spans.swap(0, 1);
    }
    let format = doc.layer(layer).and_then(Layer::format);
    let colors = doc.palette().colors().len() as u64;
    let empty = doc.transparent_index().unwrap_or(0);
    let same = rng.chance(10);
    let mut data = Vec::new();
    for span in &spans {
        for x in span.left..=span.right {
            let at = u32::try_from(x)
                .ok()
                .zip(u32::try_from(span.y).ok())
                .map(|(x, y)| rect(x, y, 1, 1));
            match format {
                Some(PixelFormat::Indexed) => match at.map(|a| doc.read_indexed(layer, frame, a)) {
                    Some(Ok(pixel)) if same => data.extend_from_slice(pixel.pixels()),
                    _ => data.push(match rng.below(100) {
                        0..40 => empty,
                        40..42 => 250,
                        _ => rng.below(colors) as u8,
                    }),
                },
                _ => match at.map(|a| doc.read_rgba(layer, frame, a)) {
                    Some(Ok(pixel)) if same => data.extend_from_slice(pixel.as_bytes()),
                    _ => {
                        let a = if rng.chance(40) {
                            0
                        } else {
                            rng.pick(&[255, 128, 1])
                        };
                        data.extend_from_slice(&[rng.below(256) as u8, 3, 7, a]);
                    }
                },
            }
        }
    }
    if rng.chance(3) {
        data.push(0);
    }
    doc.write_spans(layer, frame, &spans, &data)
        .map_or(Outcome::Failed, Outcome::Changes)
}

fn random_op(doc: &mut Document, rng: &mut Rng) -> Outcome {
    let frames = doc.frame_count();
    let extra = u64::from(rng.chance(3));
    let frame = rng.below(frames as u64 + extra) as usize;
    let all: Vec<LayerId> = doc.model().layers.keys().copied().collect();
    let pixel = pixel_layers(doc);
    let (Some(&any), Some(&layer)) = (all.first(), pixel.first()) else {
        return match doc.add_layer("l", Place::Top, PixelFormat::Rgba) {
            Ok(_) => Outcome::Id,
            Err(_) => Outcome::Failed,
        };
    };
    let any = if rng.chance(90) { rng.pick(&all) } else { any };
    let layer = if rng.chance(90) {
        rng.pick(&pixel)
    } else {
        layer
    };
    let place = |rng: &mut Rng, to: LayerId| match rng.below(4) {
        0 => Place::Above(to),
        1 => Place::Below(to),
        2 => Place::Inside(to),
        _ => Place::Top,
    };
    let result = match rng.below(32) {
        0..=8 => return random_write(doc, rng, layer, frame),
        9 | 10 => {
            let (x, y) = (position_value(rng), position_value(rng));
            doc.set_cel_position(layer, frame, x, y)
        }
        11 => doc.set_cel_opacity(layer, frame, rng.pick(&[0, 1, 128, 254, 255])),
        12 => doc.remove_cel(layer, frame),
        13 | 14 => doc.crop_cel(layer, frame),
        15 | 16 => doc.link_cel(layer, frame, rng.below(frames as u64) as usize),
        17 => doc.unlink_cel(layer, frame),
        18 => {
            let flip = if rng.chance(50) {
                Flip::Horizontal
            } else {
                Flip::Vertical
            };
            doc.flip_layer(layer, frame, flip)
        }
        19 => doc.add_frame(rng.below(frames as u64 + 1) as usize),
        20 => doc.remove_frame(frame),
        21 => doc.move_frame(frame, rng.below(frames as u64) as usize),
        22 => doc.set_frame_duration(frame, rng.pick(&[0, 1, 100, 65535, 65536])),
        23 => {
            let n = 1 + rng.below(6) as usize;
            let mut colors: Vec<Rgba8> = (0..n)
                .map(|i| Rgba8::new(i as u8 * 40, 9, rng.below(256) as u8, rng.pick(&[255, 128])))
                .collect();
            if rng.chance(50) {
                colors[0] = Rgba8::TRANSPARENT;
            }
            doc.set_palette(Palette::new(colors).unwrap())
        }
        24 => {
            let color = Rgba8::new(rng.below(256) as u8, 1, 2, rng.pick(&[0, 255, 99]));
            doc.set_palette_color(rng.below(7) as u8, color)
        }
        25 => {
            let index = rng.chance(75).then(|| rng.below(7) as u8);
            doc.set_transparent_index(index)
        }
        26 => {
            let format = if rng.chance(50) {
                PixelFormat::Indexed
            } else {
                PixelFormat::Rgba
            };
            Ok(doc.set_color_mode(format))
        }
        27 => {
            let (w, h) = (1 + rng.below(9) as u32, 1 + rng.below(9) as u32);
            let (dx, dy) = if rng.chance(10) {
                (position_value(rng), position_value(rng))
            } else {
                (rng.below(9) as i32 - 4, rng.below(9) as i32 - 4)
            };
            doc.resize_canvas(w, h, dx, dy)
        }
        28 => match rng.below(6) {
            0 => doc.set_opacity(any, rng.pick(&[0, 1, 100, 254, 255])),
            4 => doc.set_blend_mode(any, rng.pick(BlendMode::ALL)),
            1 => doc.set_visible(any, rng.chance(70)),
            2 => doc.set_locked(any, rng.chance(20)),
            3 => doc.remove_layer(any),
            _ => doc.merge_down(any),
        },
        29 => {
            let to = rng.pick(&all);
            let place = place(rng, to);
            let added = if rng.chance(25) {
                doc.add_group("g", place)
            } else {
                let format = if rng.chance(50) {
                    PixelFormat::Indexed
                } else {
                    PixelFormat::Rgba
                };
                doc.add_layer("l", place, format)
            };
            return added.map_or(Outcome::Failed, |_| Outcome::Id);
        }
        30 => {
            let to = rng.pick(&all);
            let place = place(rng, to);
            doc.move_layer(any, place)
        }
        _ => {
            let other = rng.pick(&all);
            if rng.chance(50) {
                return doc
                    .group_layers(&[any, other], "group")
                    .map_or(Outcome::Failed, |_| Outcome::Id);
            }
            doc.merge_layers(&[any, other])
        }
    };
    result.map_or(Outcome::Failed, Outcome::Changes)
}

fn start(rng: &mut Rng) -> Document {
    let palette = Palette::new(vec![
        Rgba8::TRANSPARENT,
        Rgba8::opaque(255, 0, 0),
        Rgba8::new(0, 255, 0, 128),
        Rgba8::opaque(0, 0, 255),
        Rgba8::new(9, 9, 9, 0),
    ])
    .unwrap();
    let (w, h) = (1 + rng.below(7) as u32, 1 + rng.below(6) as u32);
    let mut doc = Document::with_palette(w, h, palette, Some(0)).unwrap();
    doc.set_history_limit(usize::MAX);
    let a = doc
        .add_layer("a", Place::Top, PixelFormat::Indexed)
        .unwrap();
    doc.add_layer("b", Place::Top, PixelFormat::Rgba).unwrap();
    doc.add_layer("c", Place::Inside(a), PixelFormat::Rgba)
        .unwrap();
    doc.add_frame(1).unwrap();
    doc.add_frame(2).unwrap();
    doc.clear_history();
    doc
}

/// Runs random steps, some of several edits, some rolled back, and checks after each: the
/// model's rules, the composite against the reference, the reported changes, and that a
/// step is recorded exactly when something changed. Then undoes and redoes every step and
/// checks each state and its changes.
fn run(seed: u64, steps: usize) -> Vec<String> {
    let mut rng = Rng::new(seed);
    let mut doc = start(&mut rng);
    let mut errors = Vec::new();
    let mut states = vec![doc.clone()];
    for step in 0..steps {
        let ctx = format!("seed {seed} step {step}");
        let before = doc.clone();
        let undo_len = doc.history.undo_len();
        let edits = if rng.chance(15) { 2 + rng.below(4) } else { 1 };
        let mut changed = false;
        let mut run_edits = |doc: &mut Document, rng: &mut Rng, errors: &mut Vec<String>| {
            for _ in 0..edits {
                let mid = doc.clone();
                let mid_frames = frames(doc);
                match random_op(doc, rng) {
                    Outcome::Changes(c) => {
                        errors.extend(check_changes(&mid_frames, doc, &c, &ctx));
                        let same = if edits == 1 {
                            *doc == mid
                        } else {
                            frames(doc) == mid_frames
                        };
                        if c.is_empty() && !same {
                            errors.push(format!(
                                "{ctx}: no changes reported, but the document changed"
                            ));
                        }
                        if edits == 1 && !c.is_empty() && same {
                            errors.push(format!(
                                "{ctx}: {c:?} reported for an edit that changed nothing"
                            ));
                        }
                        changed |= !c.is_empty();
                    }
                    Outcome::Id => changed = true,
                    Outcome::Failed => {
                        let same = if edits == 1 {
                            *doc == mid
                        } else {
                            frames(doc) == mid_frames
                        };
                        if !same {
                            errors.push(format!("{ctx}: a failed edit changed the document"));
                        }
                    }
                }
            }
        };
        let rolled_back = edits > 1 && rng.chance(30);
        if rolled_back {
            let result: Result<(), ()> = doc.step(|d| {
                run_edits(d, &mut rng, &mut errors);
                Err(())
            });
            assert!(result.is_err());
            if doc != before {
                errors.push(format!("{ctx}: a failed step left changes behind"));
            }
        } else if edits > 1 {
            doc.begin_step();
            run_edits(&mut doc, &mut rng, &mut errors);
            if rng.chance(30) {
                // A nested step that is cancelled leaves no trace, also in the crop of the
                // outer step.
                let inner = doc.clone();
                doc.begin_step();
                for _ in 0..1 + rng.below(4) {
                    random_op(&mut doc, &mut rng);
                }
                if let Err(error) = doc.cancel_step() {
                    errors.push(format!("{ctx}: cancel failed: {error}"));
                }
                if doc != inner {
                    errors.push(format!("{ctx}: a cancelled step left changes behind"));
                }
                run_edits(&mut doc, &mut rng, &mut errors);
            }
            doc.end_step();
        } else {
            run_edits(&mut doc, &mut rng, &mut errors);
        }
        errors.extend(invariants(&doc, &ctx));
        for (frame, composite) in frames(&doc).iter().enumerate() {
            if *composite != reference_frame(doc.model(), frame) {
                errors.push(format!("{ctx}: frame {frame} differs from the reference"));
            }
        }
        let recorded = doc.history.undo_len() > undo_len;
        if !rolled_back && recorded != changed {
            errors.push(format!(
                "{ctx}: step recorded {recorded}, changes reported {changed}"
            ));
        }
        if recorded {
            states.push(doc.clone());
        } else if doc != before {
            errors.push(format!("{ctx}: no step recorded, but the document changed"));
        }
        if !errors.is_empty() {
            return errors;
        }
    }

    for i in (0..states.len() - 1).rev() {
        let before = frames(&doc);
        let changes = doc.undo().unwrap();
        if doc != states[i] {
            errors.push(format!("seed {seed}: undo to state {i} differs"));
            return errors;
        }
        errors.extend(check_changes(
            &before,
            &doc,
            &changes,
            &format!("seed {seed} undo {i}"),
        ));
        errors.extend(invariants(&doc, &format!("seed {seed} undo {i}")));
    }
    if doc.can_undo() {
        errors.push(format!("seed {seed}: more to undo than steps recorded"));
    }
    for (i, state) in states.iter().enumerate().skip(1) {
        let before = frames(&doc);
        let changes = doc.redo().unwrap();
        if doc != *state {
            errors.push(format!("seed {seed}: redo to state {i} differs"));
            return errors;
        }
        errors.extend(check_changes(
            &before,
            &doc,
            &changes,
            &format!("seed {seed} redo {i}"),
        ));
    }
    errors
}

#[test]
fn random_edits_keep_every_rule_and_undo_exactly() {
    let errors: Vec<String> = (0..150).flat_map(|seed| run(seed, 40)).take(10).collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

#[test]
fn writes_in_nested_and_cancelled_steps_give_the_cels_of_separate_writes() {
    for seed in 0..200 {
        let mut rng = Rng::new(seed);
        let mut doc = start(&mut rng);
        let layers = pixel_layers(&doc);
        let mut stepped = doc.clone();
        stepped.begin_step();
        for _ in 0..12 {
            let layer = rng.pick(&layers);
            let frame = rng.below(3) as usize;
            let state = rng.0;
            random_write(&mut doc, &mut rng, layer, frame);
            rng.0 = state;
            random_write(&mut stepped, &mut rng, layer, frame);
            if rng.chance(25) {
                // A nested step, ended or cancelled. Only an ended one reaches `doc`.
                let cancel = rng.chance(60);
                stepped.begin_step();
                for _ in 0..1 + rng.below(3) {
                    let layer = rng.pick(&layers);
                    let frame = rng.below(3) as usize;
                    let state = rng.0;
                    random_write(&mut stepped, &mut rng, layer, frame);
                    if !cancel {
                        rng.0 = state;
                        random_write(&mut doc, &mut rng, layer, frame);
                    }
                }
                if cancel {
                    stepped.cancel_step().unwrap();
                } else {
                    stepped.end_step();
                }
            }
            if rng.chance(10) {
                let x = rng.below(5) as i32 - 2;
                let a = doc.set_cel_position(layer, frame, x, 1).is_ok();
                let b = stepped.set_cel_position(layer, frame, x, 1).is_ok();
                assert_eq!(a, b);
            }
        }
        assert!(stepped.is_step_open());
        stepped.end_step();
        // Cancelled steps use up ids, so compare cels without them.
        assert_eq!(cels(&stepped), cels(&doc), "seed {seed}");
        assert_eq!(invariants(&stepped, "stepped"), Vec::<String>::new());
    }
}

/// A cel's layer, frame, position, size, opacity and pixels.
type CelState = (LayerId, usize, i32, i32, u32, u32, u8, Vec<u8>);

/// Every cel of every pixel layer.
fn cels(doc: &Document) -> Vec<CelState> {
    let mut out = Vec::new();
    for layer in pixel_layers(doc) {
        for frame in 0..doc.frame_count() {
            if let Some(cel) = doc.layer(layer).and_then(|l| l.cel(frame)) {
                out.push((
                    layer,
                    frame,
                    cel.x(),
                    cel.y(),
                    cel.width(),
                    cel.height(),
                    cel.opacity(),
                    cel.image().bytes().to_vec(),
                ));
            }
        }
    }
    out
}

#[test]
fn ids_run_out_instead_of_repeating() {
    let mut doc = Document::new(1, 1).unwrap();
    doc.next_id = u64::from(u32::MAX - 1);
    let last = doc.add_group("last", Place::Top).unwrap();
    // u32::MAX is never handed out, so the next id still fits in a u32 for `.octo`.
    assert_eq!(last, LayerId::new(u32::MAX - 1));
    assert_eq!(doc.next_id, u64::from(u32::MAX));
    assert_eq!(
        doc.add_layer("a", Place::Top, PixelFormat::Indexed),
        Err(DocumentError::IdsExhausted)
    );
    assert_eq!(
        doc.add_group("g", Place::Top),
        Err(DocumentError::IdsExhausted)
    );
    assert_eq!(doc.roots(), &[last]);
    assert!(doc.can_undo());
}

#[test]
fn a_new_cel_needs_two_ids() {
    let mut doc = Document::new(2, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.next_id = u64::from(u32::MAX - 1);
    assert_eq!(
        doc.write_rgba(a, 0, rect(0, 0, 1, 1), &[1, 2, 3, 4], None),
        Err(DocumentError::IdsExhausted)
    );
    assert!(doc.layer(a).unwrap().cel(0).is_none());
    assert_eq!(doc.next_id, u64::from(u32::MAX - 1));
    doc.next_id = u64::from(u32::MAX - 2);
    doc.write_rgba(a, 0, rect(0, 0, 1, 1), &[1, 2, 3, 4], None)
        .unwrap();
    assert_eq!(doc.next_id, u64::from(u32::MAX));
}

#[test]
fn cels_end_within_i32() {
    let mut doc = Document::new(4, 1).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(a, 0, rect(0, 0, 2, 1), &[9; 8], None)
        .unwrap();
    // The image is 2 wide, so its left edge may be at most 2^31 - 2.
    let last = i32::MAX - 1;
    doc.set_cel_position(a, 0, last, 0).unwrap();
    assert_eq!(
        doc.set_cel_position(a, 0, i32::MAX, 0),
        Err(DocumentError::PositionOutOfRange)
    );
    // The image is 1 high, so its top edge may be i32::MAX.
    doc.set_cel_position(a, 0, i32::MIN, i32::MAX).unwrap();
    assert_eq!(
        doc.resize_canvas(4, 1, 0, 1),
        Err(DocumentError::PositionOutOfRange)
    );
    doc.set_cel_position(a, 0, last, 0).unwrap();
    assert_eq!(
        doc.resize_canvas(4, 1, 1, 0),
        Err(DocumentError::PositionOutOfRange)
    );
    // Growing the image would push a linked cel past 2^31.
    doc.set_cel_position(a, 0, 0, 0).unwrap();
    doc.add_frame(1).unwrap();
    doc.link_cel(a, 0, 1).unwrap();
    doc.set_cel_position(a, 1, last, 0).unwrap();
    assert_eq!(
        doc.write_rgba(a, 0, rect(2, 0, 1, 1), &[9; 4], None),
        Err(DocumentError::PositionOutOfRange)
    );
    assert_eq!(invariants(&doc, "end"), Vec::<String>::new());
}

#[test]
fn cels_shift_with_frames() {
    let mut cels = Cels::default();
    let cel = |id| CelData::new(id, ImageId::new(id), 0, 0);
    cels.set(1, Some(cel(1)));
    cels.set(3, Some(cel(3)));
    cels.insert_frame(2);
    assert_eq!(cels.iter().collect::<Vec<_>>(), [(1, cel(1)), (4, cel(3))]);
    assert_eq!(cels.remove_frame(1), Some(cel(1)));
    assert_eq!(cels.iter().collect::<Vec<_>>(), [(3, cel(3))]);
    cels.move_frame(3, 0);
    assert_eq!(cels.iter().collect::<Vec<_>>(), [(0, cel(3))]);
    cels.move_frame(0, 2);
    assert_eq!(cels.iter().collect::<Vec<_>>(), [(2, cel(3))]);
    assert!(cels.alike(0..=1));
    assert!(cels.alike(2..=2));
    assert!(!cels.alike(1..=2));
    cels.set(2, None);
    assert!(cels.alike(0..=usize::MAX));
    #[allow(clippy::reversed_empty_ranges)]
    let empty = 3..=1;
    assert!(cels.alike(empty));
}

#[test]
fn undo_that_runs_out_of_memory_changes_nothing() {
    let mut doc = Document::new(4, 4).unwrap();
    let a = doc.add_layer("a", Place::Top, PixelFormat::Rgba).unwrap();
    doc.write_rgba(a, 0, rect(1, 1, 1, 1), &[1, 2, 3, 4], None)
        .unwrap();
    let image = doc.layer(a).unwrap().cel(0).unwrap().image_id();
    // A step whose undo grows the image beyond any memory.
    let huge = Area::new(0, 0, i64::from(u32::MAX), i64::from(u32::MAX));
    let step = vec![
        Edit::Resize {
            layer: a,
            image,
            area: Area::new(0, 0, 2, 1),
            buffer: Buffer::Missing(PixelFormat::Rgba),
        },
        Edit::Resize {
            layer: a,
            image,
            area: huge,
            buffer: Buffer::Missing(PixelFormat::Rgba),
        },
    ];
    let step = crate::history::Step {
        state: 0,
        edits: step,
    };
    doc.history.unpop_undo(step);
    let before = doc.clone();
    assert!(matches!(
        doc.undo(),
        Err(DocumentError::Buffer(BufferError::TooLarge { .. }))
    ));
    assert_eq!(doc, before);
    assert!(doc.can_undo());
    // The buffer prepared for the first edit is released again.
    let mut step = doc.history.pop_undo().unwrap();
    assert!(matches!(
        step.edits.first(),
        Some(Edit::Resize {
            buffer: Buffer::Missing(_),
            ..
        })
    ));
    step.edits.clear();
    assert_eq!(doc.undo().map(|c| c.len()), Ok(2));
    assert!(doc.layer(a).unwrap().cel(0).is_none());
}

#[test]
fn cropping_an_image_in_place_and_growing_it_back() {
    let mut image = Image::filled(PixelFormat::Indexed, 4, 4, 0).unwrap();
    image.bytes_mut()[5] = 7;
    assert!(image.crop(Area::new(1, 1, 1, 1)));
    assert_eq!(image.bytes(), &[7]);
    let mut grown = Image::filled(PixelFormat::Indexed, 3, 2, 0).unwrap();
    grown.clear(9);
    grown.paste(&image, Area::new(-1, 0, 3, 2));
    assert_eq!(grown.bytes(), &[9, 7, 9, 9, 9, 9]);
}

#[test]
fn every_step_gets_a_new_token() {
    let mut doc = Document::new(4, 4).unwrap();
    assert_eq!(doc.step_token(), None);
    let mut seen = Vec::new();
    let mut fresh = |token: Option<StepToken>| {
        let token = token.expect("an open step");
        assert!(!seen.contains(&token), "{token:?} repeats");
        seen.push(token);
        token
    };

    doc.begin_step();
    let outer = fresh(doc.step_token());
    // A nested step has its own token, and the outer one comes back when it ends.
    doc.begin_step();
    fresh(doc.step_token());
    doc.end_step();
    assert_eq!(doc.step_token(), Some(outer));
    doc.begin_step();
    fresh(doc.step_token());
    doc.cancel_step().unwrap();
    assert_eq!(doc.step_token(), Some(outer));

    // A step at the same depth after an undo, a redo, an end, a cancel or clearing history.
    let ends: [fn(&mut Document); 5] = [
        |d| {
            d.undo().unwrap();
        },
        |d| {
            d.redo().unwrap();
        },
        |d| d.end_step(),
        |d| {
            d.cancel_step().unwrap();
        },
        |d| d.clear_history(),
    ];
    for end in ends {
        end(&mut doc);
        assert_eq!(doc.step_token(), None);
        doc.begin_step();
        fresh(doc.step_token());
    }

    // `step` begins a step too, and leaves the outer one current.
    let open = doc.step_token();
    let inner = doc
        .step(|d| Ok::<_, DocumentError>(d.step_token()))
        .unwrap();
    fresh(inner);
    assert_eq!(doc.step_token(), open);
    doc.end_step();
    assert_eq!(doc.step_token(), None);
}
