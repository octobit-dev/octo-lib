//! The `Document` class, its `Change`, `Layer` and `Cel` values, and `.octo` files.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use numpy::{PyArray1, PyArray3, PyArrayMethods, PyUntypedArray};
use pyo3::exceptions::{PyRuntimeError, PyTypeError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyString, PyTuple};

use octobit_core::octo::{self, Info, OctoFile, ReadOptions};
use octobit_core::{
    BlendMode, Change, Document, DocumentError, Layer, LayerId, LayerKind, PixelFormat, Place, Rect,
};

use crate::arrays;
use crate::canvas::coordinate;
use crate::errors::{Code, Int, error, octo_error};
use crate::palette::PyPalette;

/// What a call changed: `kind`, and the layer, frame and canvas rectangle where they apply.
#[pyclass(name = "Change", module = "octobit", frozen, eq, hash, get_all)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PyChange {
    /// `pixels`, `cel`, `layer`, `layers`, `frames`, `canvas`, `palette` or `color-mode`.
    kind: &'static str,
    /// The layer of `pixels`, `cel` and `layer`, otherwise `None`.
    layer: Option<u32>,
    /// The frame of `pixels` and `cel`, otherwise `None`.
    frame: Option<usize>,
    /// The canvas rectangle `(x, y, width, height)` of `pixels`, otherwise `None`.
    rect: Option<(u32, u32, u32, u32)>,
}

impl From<Change> for PyChange {
    fn from(change: Change) -> Self {
        let (kind, layer, frame, rect) = match change {
            Change::Pixels { layer, frame, rect } => (
                "pixels",
                Some(layer.get()),
                Some(frame),
                Some((rect.x, rect.y, rect.width, rect.height)),
            ),
            Change::Cel { layer, frame } => ("cel", Some(layer.get()), Some(frame), None),
            Change::Layer(layer) => ("layer", Some(layer.get()), None, None),
            Change::Frames => ("frames", None, None, None),
            Change::Canvas => ("canvas", None, None, None),
            Change::Palette => ("palette", None, None, None),
            Change::ColorMode => ("color-mode", None, None, None),
            // `Layers`, and any kind a later core adds: `layers` redraws everything.
            _ => ("layers", None, None, None),
        };
        Self {
            kind,
            layer,
            frame,
            rect,
        }
    }
}

#[pymethods]
impl PyChange {
    fn __repr__(&self) -> String {
        format!(
            "Change(kind='{}', layer={}, frame={}, rect={})",
            self.kind,
            optional(self.layer),
            optional(self.frame),
            self.rect.map_or_else(
                || "None".to_owned(),
                |(x, y, w, h)| format!("({x}, {y}, {w}, {h})")
            ),
        )
    }
}

/// Writes a value or `None`, as Python would.
fn optional(value: Option<impl std::fmt::Display>) -> String {
    value.map_or_else(|| "None".to_owned(), |v| v.to_string())
}

/// A layer at the time of the call.
#[pyclass(name = "Layer", module = "octobit", frozen, eq, hash)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PyLayer {
    #[pyo3(get)]
    id: u32,
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    kind: &'static str,
    #[pyo3(get)]
    visible: bool,
    #[pyo3(get)]
    locked: bool,
    #[pyo3(get)]
    opacity: u8,
    #[pyo3(get)]
    blend_mode: &'static str,
    #[pyo3(get)]
    parent: Option<u32>,
    children: Vec<u32>,
}

impl From<&Layer> for PyLayer {
    fn from(layer: &Layer) -> Self {
        Self {
            id: layer.id().get(),
            name: layer.name().to_owned(),
            kind: layer_kind(layer),
            visible: layer.visible(),
            locked: layer.locked(),
            opacity: layer.opacity(),
            blend_mode: blend_mode_name(layer.blend_mode()),
            parent: layer.parent().map(LayerId::get),
            children: layer.children().iter().map(|id| id.get()).collect(),
        }
    }
}

/// Returns `indexed`, `rgba` or `group`.
fn layer_kind(layer: &Layer) -> &'static str {
    match (layer.kind(), layer.format()) {
        (LayerKind::Pixel, Some(PixelFormat::Indexed)) => "indexed",
        (LayerKind::Pixel, _) => "rgba",
        _ => "group",
    }
}

#[pymethods]
impl PyLayer {
    /// The ids of the child layers, bottom to top: the layers of a group, or the layers
    /// clipped to a pixel layer.
    #[getter]
    fn children<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, &self.children)
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let name = PyString::new(py, &self.name).repr()?;
        let children: Vec<String> = self.children.iter().map(u32::to_string).collect();
        let comma = if children.len() == 1 { "," } else { "" };
        Ok(format!(
            "Layer(id={}, name={name}, kind='{}', visible={}, locked={}, opacity={}, \
             blend_mode='{}', parent={}, children=({}{comma}))",
            self.id,
            self.kind,
            python_bool(self.visible),
            python_bool(self.locked),
            self.opacity,
            self.blend_mode,
            optional(self.parent),
            children.join(", "),
        ))
    }
}

fn python_bool(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

/// Where a cel's image lies on the canvas and its opacity. `x` and `y` may be negative.
#[pyclass(name = "Cel", module = "octobit", frozen, eq, hash, get_all)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PyCel {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    opacity: u8,
}

#[pymethods]
impl PyCel {
    fn __repr__(&self) -> String {
        format!(
            "Cel(x={}, y={}, width={}, height={}, opacity={})",
            self.x, self.y, self.width, self.height, self.opacity
        )
    }
}

/// What a `.octo` file keeps next to the document: its name, metadata, editor state,
/// history log and unknown chunks that are safe to copy. `read_octo` returns it and `write_octo` takes it
/// back. Only the version of the file can be read.
#[pyclass(name = "OctoInfo", module = "octobit", frozen)]
pub struct PyOctoInfo {
    version: u8,
    info: Info,
}

#[pymethods]
impl PyOctoInfo {
    /// The version of the file it was read from, 1 or 2.
    #[getter]
    fn version(&self) -> u8 {
        self.version
    }

    fn __repr__(&self) -> String {
        format!("OctoInfo(version={})", self.version)
    }
}

/// A layered document with frames, a palette and undo history. Every edit is one undo step
/// and returns a list of `Change`; an empty list means nothing changed. A call that raises
/// changes nothing. Use a document from one thread at a time: while `composite` or
/// `write_octo` runs on it, an edit from another thread raises `RuntimeError`. Only the end of
/// a step waits for them.
#[pyclass(name = "Document", module = "octobit", eq)]
pub struct PyDocument {
    /// The one field that holds the document, so a later editor facade can move it out.
    doc: Document,
    /// The calls that read the document without the GIL. Each holds a shared borrow.
    readers: AtomicUsize,
    /// The threads that wait for the readers to end a step. New readers wait for them, so a
    /// thread that reads in a loop cannot keep a step open.
    ending: AtomicUsize,
}

impl PartialEq for PyDocument {
    fn eq(&self, other: &Self) -> bool {
        self.doc == other.doc
    }
}

/// How long a thread that waits for another one sleeps before it looks again.
const PAUSE: Duration = Duration::from_micros(200);

/// Runs `read` on the document without the GIL, so other Python threads run meanwhile.
fn read<R: Send>(
    document: &Bound<'_, PyDocument>,
    read: impl FnOnce(&Document) -> R + Send,
) -> PyResult<R> {
    let py = document.py();
    let this = loop {
        let this = document.try_borrow()?;
        if this.ending.load(Ordering::Relaxed) == 0 {
            break this;
        }
        drop(this);
        py.detach(|| thread::sleep(PAUSE));
    };
    let _reader = Reader::new(&this.readers);
    let doc = &this.doc;
    Ok(py.detach(|| read(doc)))
}

/// Counts one reader while it lives, also when the read panics. The GIL is held whenever a
/// counter changes or the document is borrowed, also on free-threaded Python, where the module
/// turns it on (`gil_used`). So the counters need no ordering of their own.
struct Reader<'a>(&'a AtomicUsize);

impl<'a> Reader<'a> {
    fn new(readers: &'a AtomicUsize) -> Self {
        readers.fetch_add(1, Ordering::Relaxed);
        Self(readers)
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Ends a step, and waits for calls that read the document in other threads.
///
/// Fails if the document is in use in another way. That takes Python code that runs inside a
/// call on this document, such as `__index__` of an argument, where waiting could take forever.
fn end_step(document: &Bound<'_, PyDocument>) -> PyResult<()> {
    let mut waiting = false;
    loop {
        if let Ok(mut this) = document.try_borrow_mut() {
            if waiting {
                *this.ending.get_mut() -= 1;
            }
            this.doc.end_step();
            return Ok(());
        }
        match document.try_borrow() {
            Ok(this) if this.readers.load(Ordering::Relaxed) > 0 => {
                if !waiting {
                    this.ending.fetch_add(1, Ordering::Relaxed);
                    waiting = true;
                }
            }
            Ok(this) => {
                if waiting {
                    this.ending.fetch_sub(1, Ordering::Relaxed);
                }
                return Err(PyRuntimeError::new_err("the document is in use"));
            }
            // Another thread edits; it had to start after the readers were done.
            Err(_) if waiting => {}
            Err(error) => return Err(error.into()),
        }
        document.py().detach(|| thread::sleep(PAUSE));
    }
}

/// The changes of an edit, or its error.
type Changes = PyResult<Vec<PyChange>>;

fn changes(result: Result<Vec<Change>, DocumentError>) -> Changes {
    Ok(result
        .map_err(octo_error)?
        .into_iter()
        .map(PyChange::from)
        .collect())
}

/// Converts a layer id from Python. Any number in `u32` is an id; one that names no layer
/// raises `unknown-layer` where it is used.
fn layer_id(Int(value): Int) -> PyResult<LayerId> {
    u32::try_from(value).map(LayerId::new).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("layer id {value} is outside the range 0 to 2^32-1"),
        )
    })
}

/// Converts a frame or another count from Python.
fn index(Int(value): Int, what: &str) -> PyResult<usize> {
    usize::try_from(value).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("{what} is {value}, it must be 0 or more"),
        )
    })
}

fn opacity(Int(value): Int) -> PyResult<u8> {
    u8::try_from(value).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("opacity is {value}, outside the range 0 to 255"),
        )
    })
}

fn offset(Int(value): Int, what: &str) -> PyResult<i32> {
    i32::try_from(value).map_err(|_| {
        error(
            Code::InvalidArgument,
            format!("{what} is {value}, outside the range -2^31 to 2^31-1"),
        )
    })
}

/// Reads the keywords `above`, `below` and `inside`, of which at most one may be given.
fn place(above: Option<Int>, below: Option<Int>, inside: Option<Int>) -> PyResult<Place> {
    match (above, below, inside) {
        (None, None, None) => Ok(Place::Top),
        (Some(id), None, None) => Ok(Place::Above(layer_id(id)?)),
        (None, Some(id), None) => Ok(Place::Below(layer_id(id)?)),
        (None, None, Some(id)) => Ok(Place::Inside(layer_id(id)?)),
        _ => Err(PyTypeError::new_err(
            "give at most one of above, below and inside",
        )),
    }
}

fn color_mode_name(format: PixelFormat) -> &'static str {
    match format {
        PixelFormat::Indexed => "indexed",
        _ => "rgba",
    }
}

fn color_mode(name: &str) -> PyResult<PixelFormat> {
    match name {
        "indexed" => Ok(PixelFormat::Indexed),
        "rgba" => Ok(PixelFormat::Rgba),
        other => Err(error(
            Code::InvalidArgument,
            format!("unknown color mode {other:?}, expected \"indexed\" or \"rgba\""),
        )),
    }
}

/// The blend modes with their names, the same as in the npm package, in the order of
/// [`BlendMode::ALL`].
const BLEND_MODES: [(BlendMode, &str); 11] = [
    (BlendMode::Normal, "normal"),
    (BlendMode::Multiply, "multiply"),
    (BlendMode::Screen, "screen"),
    (BlendMode::Overlay, "overlay"),
    (BlendMode::Darken, "darken"),
    (BlendMode::Lighten, "lighten"),
    (BlendMode::HardLight, "hard-light"),
    (BlendMode::Difference, "difference"),
    (BlendMode::Exclusion, "exclusion"),
    (BlendMode::Addition, "addition"),
    (BlendMode::Subtract, "subtract"),
];

// Every mode of the engine has a name: a new mode stops the build until it gets one.
const _: () = {
    assert!(BLEND_MODES.len() == BlendMode::ALL.len());
    let mut i = 0;
    while i < BLEND_MODES.len() {
        assert!(BLEND_MODES[i].0.octo() == BlendMode::ALL[i].octo());
        i += 1;
    }
};

fn blend_mode_name(mode: BlendMode) -> &'static str {
    // The table covers BlendMode::ALL, checked above, so the fallback is never used.
    BLEND_MODES
        .iter()
        .find(|(m, _)| *m == mode)
        .map_or("unknown", |(_, name)| name)
}

fn blend_mode(name: &str) -> PyResult<BlendMode> {
    BLEND_MODES
        .iter()
        .find(|(_, n)| *n == name)
        .map(|(mode, _)| *mode)
        .ok_or_else(|| {
            let names: Vec<&str> = BLEND_MODES.iter().map(|(_, n)| *n).collect();
            error(
                Code::InvalidArgument,
                format!(
                    "unknown blend mode {name:?}, expected one of {}",
                    names.join(", ")
                ),
            )
        })
}

/// Converts a rectangle `(x, y, width, height)` from Python.
fn rect((x, y, width, height): (Int, Int, Int, Int)) -> PyResult<Rect> {
    Ok(Rect {
        x: coordinate(x, "x")?,
        y: coordinate(y, "y")?,
        width: coordinate(width, "width")?,
        height: coordinate(height, "height")?,
    })
}

impl From<Document> for PyDocument {
    fn from(doc: Document) -> Self {
        Self {
            doc,
            readers: AtomicUsize::new(0),
            ending: AtomicUsize::new(0),
        }
    }
}

impl PyDocument {
    fn layer_ref(&self, id: LayerId) -> PyResult<&Layer> {
        self.doc
            .layer(id)
            .ok_or_else(|| octo_error(DocumentError::UnknownLayer(id)))
    }

    fn check_frame(&self, frame: usize) -> PyResult<()> {
        let count = self.doc.frame_count();
        if frame < count {
            Ok(())
        } else {
            Err(octo_error(DocumentError::FrameOutOfRange { frame, count }))
        }
    }
}

#[pymethods]
impl PyDocument {
    /// Creates an empty document: one frame of 100 ms, no layers and a palette of one
    /// transparent color that is also the transparent index 0. `color_mode` is `indexed` or
    /// `rgba`; there is nothing to undo.
    #[new]
    #[pyo3(signature = (width, height, color_mode = "indexed"))]
    fn new(width: Int, height: Int, color_mode: &str) -> PyResult<Self> {
        let format = self::color_mode(color_mode)?;
        let mut doc = Document::new(coordinate(width, "width")?, coordinate(height, "height")?)
            .map_err(octo_error)?;
        if format != PixelFormat::Indexed {
            doc.set_color_mode(format);
            doc.clear_history();
        }
        Ok(Self::from(doc))
    }

    /// Creates an indexed document with `palette` and a transparent index, or `None` if
    /// every index is a color.
    #[staticmethod]
    fn with_palette(
        width: Int,
        height: Int,
        palette: PyRef<'_, PyPalette>,
        transparent_index: Option<Int>,
    ) -> PyResult<Self> {
        let transparent = transparent_index
            .map(|Int(index)| {
                u8::try_from(index).map_err(|_| {
                    error(
                        Code::InvalidArgument,
                        format!("transparent index is {index}, outside the range 0 to 255"),
                    )
                })
            })
            .transpose()?;
        let doc = Document::with_palette(
            coordinate(width, "width")?,
            coordinate(height, "height")?,
            palette.0.clone(),
            transparent,
        )
        .map_err(octo_error)?;
        Ok(Self::from(doc))
    }

    /// Canvas width in pixels.
    #[getter]
    fn width(&self) -> u32 {
        self.doc.width()
    }

    /// Canvas height in pixels.
    #[getter]
    fn height(&self) -> u32 {
        self.doc.height()
    }

    /// `indexed` or `rgba`: the format a UI offers for new layers and export.
    #[getter]
    fn color_mode(&self) -> &'static str {
        color_mode_name(self.doc.color_mode())
    }

    /// The palette index that draws nothing, or `None`.
    #[getter]
    fn transparent_index(&self) -> Option<u8> {
        self.doc.transparent_index()
    }

    /// The number of frames, at least 1.
    #[getter]
    fn frame_count(&self) -> usize {
        self.doc.frame_count()
    }

    /// Whether `undo` has a step to undo.
    #[getter]
    fn can_undo(&self) -> bool {
        self.doc.can_undo()
    }

    /// Whether `redo` has a step to redo.
    #[getter]
    fn can_redo(&self) -> bool {
        self.doc.can_redo()
    }

    /// The palette that indexed pixels refer to.
    #[getter]
    fn palette(&self) -> PyPalette {
        PyPalette(self.doc.palette().clone())
    }

    /// Returns how long each frame shows, in milliseconds.
    fn frame_durations(&self) -> Vec<u32> {
        (0..self.doc.frame_count())
            .filter_map(|frame| self.doc.frame_duration(frame))
            .collect()
    }

    /// Returns every layer, depth first: each list bottom to top, a group before its
    /// children.
    fn layers(&self) -> Vec<PyLayer> {
        let mut out = Vec::new();
        let mut stack: Vec<LayerId> = self.doc.roots().iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            if let Some(layer) = self.doc.layer(id) {
                out.push(PyLayer::from(layer));
                stack.extend(layer.children().iter().rev());
            }
        }
        out
    }

    /// Returns one layer.
    fn layer(&self, id: Int) -> PyResult<PyLayer> {
        Ok(PyLayer::from(self.layer_ref(layer_id(id)?)?))
    }

    /// Returns the cel of a layer in a frame, or `None` for no cel or a group. A missing
    /// frame raises `frame-out-of-range`.
    fn cel(&self, layer: Int, frame: Int) -> PyResult<Option<PyCel>> {
        let layer = self.layer_ref(layer_id(layer)?)?;
        let frame = index(frame, "frame")?;
        self.check_frame(frame)?;
        Ok(layer.cel(frame).map(|cel| PyCel {
            x: cel.x(),
            y: cel.y(),
            width: cel.width(),
            height: cel.height(),
            opacity: cel.opacity(),
        }))
    }

    /// Returns the composite of `frame` inside `rect`, `(x, y, width, height)`, the whole
    /// canvas by default, as a new NumPy `uint8` array of shape `(height, width, 4)`.
    #[pyo3(
        signature = (frame = Int(0), rect = None),
        text_signature = "($self, frame=0, rect=None)"
    )]
    fn composite<'py>(
        slf: &Bound<'py, Self>,
        frame: Int,
        rect: Option<(Int, Int, Int, Int)>,
    ) -> PyResult<Bound<'py, PyArray3<u8>>> {
        let frame = index(frame, "frame")?;
        let rect = match rect {
            Some(value) => self::rect(value)?,
            None => {
                let this = slf.try_borrow()?;
                Rect {
                    x: 0,
                    y: 0,
                    width: this.doc.width(),
                    height: this.doc.height(),
                }
            }
        };
        let image = read(slf, |doc| doc.composite(frame, rect))?.map_err(octo_error)?;
        let shape = [image.height() as usize, image.width() as usize, 4];
        // `from_vec` takes over the bytes, so the pixels exist once, not twice.
        PyArray1::from_vec(slf.py(), image.into_bytes()).reshape(shape)
    }

    /// Returns a copy of the pixels of the cel's whole image: shape `(h, w)` for an indexed
    /// layer, `(h, w, 4)` for RGBA. `None` for no cel or a group.
    fn cel_pixels<'py>(
        &self,
        py: Python<'py>,
        layer: Int,
        frame: Int,
    ) -> PyResult<Option<Bound<'py, PyUntypedArray>>> {
        let layer = self.layer_ref(layer_id(layer)?)?;
        let frame = index(frame, "frame")?;
        self.check_frame(frame)?;
        let Some(cel) = layer.cel(frame) else {
            return Ok(None);
        };
        let image = cel.image();
        let (height, width) = (image.height() as usize, image.width() as usize);
        let flat = PyArray1::from_vec(py, arrays::try_copy(image.bytes())?);
        let array = match image.format() {
            PixelFormat::Indexed => flat
                .reshape([height, width])?
                .cast_into::<PyUntypedArray>()?,
            _ => flat
                .reshape([height, width, 4])?
                .cast_into::<PyUntypedArray>()?,
        };
        Ok(Some(array))
    }

    /// Adds a layer of `kind`, `indexed`, `rgba` or `group`, the color mode by default, and
    /// returns its id. At most one of `above`, `below` and `inside`, each a layer id; none
    /// puts it on top of the root list.
    #[pyo3(signature = (name, kind = None, *, above = None, below = None, inside = None))]
    fn add_layer(
        &mut self,
        name: &str,
        kind: Option<&str>,
        above: Option<Int>,
        below: Option<Int>,
        inside: Option<Int>,
    ) -> PyResult<u32> {
        let place = place(above, below, inside)?;
        let id = match kind {
            None => self.doc.add_layer(name, place, self.doc.color_mode()),
            Some("indexed") => self.doc.add_layer(name, place, PixelFormat::Indexed),
            Some("rgba") => self.doc.add_layer(name, place, PixelFormat::Rgba),
            Some("group") => self.doc.add_group(name, place),
            Some(other) => {
                return Err(error(
                    Code::InvalidArgument,
                    format!(
                        "unknown layer kind {other:?}, expected \"indexed\", \"rgba\" or \
                         \"group\""
                    ),
                ));
            }
        };
        Ok(id.map_err(octo_error)?.get())
    }

    /// Removes a layer and its children.
    fn remove_layer(&mut self, id: Int) -> Changes {
        changes(self.doc.remove_layer(layer_id(id)?))
    }

    /// Renames a layer.
    fn rename_layer(&mut self, id: Int, name: &str) -> Changes {
        changes(self.doc.rename_layer(layer_id(id)?, name))
    }

    /// Moves a layer: at most one of `above`, `below` and `inside`; none puts it on top of
    /// the root list.
    #[pyo3(signature = (id, *, above = None, below = None, inside = None))]
    fn move_layer(
        &mut self,
        id: Int,
        above: Option<Int>,
        below: Option<Int>,
        inside: Option<Int>,
    ) -> Changes {
        let place = place(above, below, inside)?;
        changes(self.doc.move_layer(layer_id(id)?, place))
    }

    /// Shows or hides a layer.
    fn set_visible(&mut self, id: Int, visible: bool) -> Changes {
        changes(self.doc.set_visible(layer_id(id)?, visible))
    }

    /// Locks or unlocks a layer. A locked layer refuses pixel writes.
    fn set_locked(&mut self, id: Int, locked: bool) -> Changes {
        changes(self.doc.set_locked(layer_id(id)?, locked))
    }

    /// Sets the opacity of a layer, 0 to 255.
    fn set_opacity(&mut self, id: Int, opacity: Int) -> Changes {
        changes(self.doc.set_opacity(layer_id(id)?, self::opacity(opacity)?))
    }

    /// Sets how a layer blends with what is below it: `normal`, `multiply`, `screen`,
    /// `overlay`, `darken`, `lighten`, `hard-light`, `difference`, `exclusion`, `addition`
    /// or `subtract`.
    fn set_blend_mode(&mut self, id: Int, mode: &str) -> Changes {
        changes(self.doc.set_blend_mode(layer_id(id)?, blend_mode(mode)?))
    }

    /// Inserts a frame of 100 ms without cels at `index`, the end by default.
    #[pyo3(signature = (index = None))]
    fn add_frame(&mut self, index: Option<Int>) -> Changes {
        let index = match index {
            Some(value) => self::index(value, "index")?,
            None => self.doc.frame_count(),
        };
        changes(self.doc.add_frame(index))
    }

    /// Removes a frame and its cels.
    fn remove_frame(&mut self, index: Int) -> Changes {
        changes(self.doc.remove_frame(self::index(index, "index")?))
    }

    /// Moves the frame at `src` to `dst`.
    fn move_frame(&mut self, src: Int, dst: Int) -> Changes {
        changes(self.doc.move_frame(index(src, "src")?, index(dst, "dst")?))
    }

    /// Sets how long a frame shows, 1 to 65535 milliseconds.
    fn set_frame_duration(&mut self, frame: Int, duration: Int) -> Changes {
        let Int(duration) = duration;
        let duration = u32::try_from(duration).map_err(|_| {
            error(
                Code::InvalidArgument,
                format!("a frame duration of {duration} ms is outside 1 to 65535 ms"),
            )
        })?;
        changes(
            self.doc
                .set_frame_duration(index(frame, "frame")?, duration),
        )
    }

    /// Writes a 2D integer array of palette indices, shape `(h, w)`, with its top left at
    /// (`x`, `y`). The transparent index erases.
    fn write_indexed(
        slf: &Bound<'_, Self>,
        layer: Int,
        frame: Int,
        x: Int,
        y: Int,
        pixels: &Bound<'_, PyAny>,
    ) -> Changes {
        let (width, height, bytes) =
            arrays::indices(pixels, 256, Code::IndexOutOfPalette, "pixels")?;
        let rect = Rect {
            x: coordinate(x, "x")?,
            y: coordinate(y, "y")?,
            width,
            height,
        };
        let (layer, frame) = (layer_id(layer)?, index(frame, "frame")?);
        // Borrowed only now: reading `pixels` can run Python code.
        let doc = &mut slf.try_borrow_mut()?.doc;
        changes(doc.write_indexed(layer, frame, rect, &bytes, None))
    }

    /// Writes a NumPy `uint8` RGBA array of shape `(h, w, 4)` with its top left at
    /// (`x`, `y`). Alpha 0 erases.
    fn write_rgba(
        slf: &Bound<'_, Self>,
        layer: Int,
        frame: Int,
        x: Int,
        y: Int,
        image: &Bound<'_, PyAny>,
    ) -> Changes {
        let (width, height, array) = arrays::rgba(image, arrays::check_size)?;
        let readonly = array.as_ref().map(|a| a.readonly());
        let bytes = match &readonly {
            Some(view) => view.as_slice()?,
            None => &[],
        };
        let rect = Rect {
            x: coordinate(x, "x")?,
            y: coordinate(y, "y")?,
            width,
            height,
        };
        let (layer, frame) = (layer_id(layer)?, index(frame, "frame")?);
        let doc = &mut slf.try_borrow_mut()?.doc;
        changes(doc.write_rgba(layer, frame, rect, bytes, None))
    }

    /// Replaces the palette. Every index that pixels use must stay in it.
    fn set_palette(&mut self, palette: PyRef<'_, PyPalette>) -> Changes {
        changes(self.doc.set_palette(palette.0.clone()))
    }

    /// Resizes the canvas and moves every cel by the offset, which may be negative.
    #[pyo3(
        signature = (width, height, offset_x = Int(0), offset_y = Int(0)),
        text_signature = "($self, width, height, offset_x=0, offset_y=0)"
    )]
    fn resize_canvas(&mut self, width: Int, height: Int, offset_x: Int, offset_y: Int) -> Changes {
        changes(self.doc.resize_canvas(
            coordinate(width, "width")?,
            coordinate(height, "height")?,
            offset(offset_x, "offset_x")?,
            offset(offset_y, "offset_y")?,
        ))
    }

    /// Undoes the last step.
    fn undo(&mut self) -> Changes {
        changes(self.doc.undo())
    }

    /// Redoes the last undone step.
    fn redo(&mut self) -> Changes {
        changes(self.doc.redo())
    }

    /// Starts a step: edits until the matching `end_step` undo as one. Steps nest; the
    /// outermost counts.
    fn begin_step(&mut self) {
        self.doc.begin_step();
    }

    /// Ends a step started with `begin_step`. Without an open step it does nothing.
    fn end_step(slf: &Bound<'_, Self>) -> PyResult<()> {
        end_step(slf)
    }

    /// Returns a context manager that runs `begin_step` and `end_step`, also when the block
    /// raises. Leaving the block waits while another thread runs `composite` or `write_octo`
    /// on the document.
    fn step(slf: Py<Self>) -> Step {
        Step { doc: slf }
    }

    fn __repr__(&self) -> String {
        format!(
            "Document(width={}, height={}, color_mode='{}', frame_count={})",
            self.doc.width(),
            self.doc.height(),
            color_mode_name(self.doc.color_mode()),
            self.doc.frame_count()
        )
    }
}

/// The context manager of `Document.step`.
#[pyclass(module = "octobit", frozen)]
pub struct Step {
    doc: Py<PyDocument>,
}

#[pymethods]
impl Step {
    fn __enter__(&self, py: Python<'_>) -> PyResult<()> {
        self.doc.bind(py).try_borrow_mut()?.doc.begin_step();
        Ok(())
    }

    /// Ends the step and lets an exception of the block propagate. Waits while another thread
    /// reads the document.
    fn __exit__(
        &self,
        py: Python<'_>,
        kind: Option<&Bound<'_, PyAny>>,
        _value: Option<&Bound<'_, PyAny>>,
        _traceback: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        match end_step(self.doc.bind(py)) {
            // The exception of the block is the one the caller needs to see.
            Err(error) if kind.is_none() => Err(error),
            _ => Ok(false),
        }
    }
}

/// Reads a `.octo` file of version 1 or 2 from `bytes` or any other C-contiguous buffer of
/// bytes, such as `bytearray` or `memoryview`, and returns the document and its `OctoInfo`.
/// Version 2 drafts raise `OctoError` with the code `draft` unless `allow_draft` is set.
#[pyfunction]
#[pyo3(signature = (data, allow_draft = false))]
pub fn read_octo(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    allow_draft: bool,
) -> PyResult<(PyDocument, PyOctoInfo)> {
    let mut options = ReadOptions::default();
    options.allow_draft = allow_draft;
    let file = if let Ok(bytes) = data.cast::<PyBytes>() {
        let bytes = bytes.as_bytes();
        py.detach(|| octo::read(bytes, &options))
    } else {
        let array = arrays::byte_buffer(data, "data")?;
        let view = array.readonly();
        // The GIL stays held: other threads may write to a `bytearray` or `memoryview`.
        octo::read(view.as_slice()?, &options)
    }
    .map_err(octo_error)?;
    let version = match &file {
        OctoFile::V1(..) => 1,
        // Every file that is not version 1 starts with the version 2 magic.
        _ => 2,
    };
    let (doc, info) = file.into_parts();
    Ok((PyDocument::from(doc), PyOctoInfo { version, info }))
}

/// Writes a version 2 `.octo` file, the same bytes for the same document and info on every
/// platform. Without `info` the file has no name, metadata, editor state or history, and
/// `history = False` leaves out only the history.
#[pyfunction]
#[pyo3(signature = (document, info = None, *, history = true))]
pub fn write_octo<'py>(
    document: &Bound<'py, PyDocument>,
    info: Option<PyRef<'_, PyOctoInfo>>,
    history: bool,
) -> PyResult<Bound<'py, PyBytes>> {
    let mut changed = Info::default();
    let info = match &info {
        Some(info) if !history && info.info.history.is_some() => {
            // The unknown chunks can hold 256 MiB, and a clone cannot fail with an error.
            let chunks = info.info.unknown_chunks.iter();
            arrays::try_vec::<u8>(chunks.map(|(_, payload)| payload.len()).sum())?;
            changed.clone_from(&info.info);
            changed.history = None;
            &changed
        }
        Some(info) => &info.info,
        None => &changed,
    };
    let bytes = read(document, |doc| octo::write(doc, info))?.map_err(octo_error)?;
    arrays::bytes(document.py(), &bytes)
}
