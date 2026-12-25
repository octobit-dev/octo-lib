import struct
import threading
import time
import zlib
from pathlib import Path

import numpy as np
import pytest

import octobit
from octobit import Document, OctoError, OctoInfo, Palette, read_octo, write_octo

OCTO = Path(__file__).resolve().parents[3] / "tests" / "octo"

CORPUS = [
    "layers",
    "animation",
    "tiles",
    "opaque",
    "tiles-2d",
    "stored-images",
    "unknown-chunks",
    "minor-version",
    "ramps",
    "meta-values",
    "blend",
]


def read(name, allow_draft=True):
    return read_octo((OCTO / f"{name}.octo").read_bytes(), allow_draft=allow_draft)


def expected(name):
    return octobit.decode_png((OCTO / f"{name}.png").read_bytes())


def flat(changes):
    """Changes as (kind, layer, frame, x, y, w, h) tuples, None where unused."""
    return [(c.kind, c.layer, c.frame, *(c.rect or (None,) * 4)) for c in changes]


def cel(doc, layer, frame):
    c = doc.cel(layer, frame)
    return None if c is None else (c.x, c.y, c.width, c.height, c.opacity)


def code(excinfo):
    return excinfo.value.code


def chunks(data):
    """The chunks of a version 2 file as (tag, payload) pairs."""
    out, at = [], 16
    while at < len(data):
        (length,) = struct.unpack_from("<I", data, at)
        tag, codec = data[at + 4 : at + 8], data[at + 8]
        stored = data[at + 16 : at + 16 + length]
        out.append((tag, zlib.decompress(stored) if codec == 1 else stored))
        at += 20 + length
    return out


# Corpus


@pytest.mark.parametrize("name", CORPUS)
def test_corpus_composites(name):
    doc, info = read(name)
    assert info.version == 2
    for frame in range(doc.frame_count):
        np.testing.assert_array_equal(doc.composite(frame), expected(f"{name}-{frame}"))


def test_layers_structure():
    doc, _ = read("layers")
    assert (doc.width, doc.height, doc.color_mode) == (16, 12, "indexed")
    assert doc.transparent_index == 0
    assert len(doc.palette) == 8
    assert doc.frame_durations() == [100]
    layers = doc.layers()
    assert [layer.id for layer in layers] == [2, 5, 8, 11, 12, 15, 18]
    rows = [(l.name, l.kind, l.visible, l.opacity, l.parent, l.children) for l in layers]
    assert rows == [
        ("ground", "indexed", True, 255, None, ()),
        ("body", "indexed", True, 255, None, (8,)),
        ("stripes", "rgba", True, 255, 5, ()),
        ("effects", "group", True, 200, None, (12, 15)),
        ("glow", "rgba", True, 255, 11, ()),
        ("shade", "indexed", True, 255, 11, ()),
        ("hidden", "rgba", False, 255, None, ()),
    ]
    cels = [cel(doc, layer.id, 0) for layer in layers]
    assert cels == [
        (0, 8, 16, 4, 255),
        (-2, -1, 4, 6, 255),
        (0, 1, 7, 2, 255),
        None,
        (9, 2, 5, 5, 255),
        (10, 4, 4, 4, 128),
        (0, 0, 16, 1, 255),
    ]
    assert doc.layer(5) == layers[1]
    assert doc.layer(5).locked is False


def test_animation_structure():
    doc, _ = read("animation")
    assert (doc.width, doc.height, doc.color_mode) == (12, 8, "rgba")
    assert doc.frame_durations() == [100, 200, 300]
    assert [(l.id, l.name, l.kind) for l in doc.layers()] == [
        (7, "trail", "rgba"),
        (2, "ball", "indexed"),
    ]
    assert cel(doc, 2, 2) == (8, 2, 4, 4, 96)
    assert cel(doc, 7, 0) is None


def test_opaque_structure():
    doc, _ = read("opaque")
    assert doc.transparent_index is None
    assert len(doc.palette) == 2


@pytest.mark.parametrize("name", ["layers", "animation", "tiles", "opaque", "tiles-2d", "blend"])
def test_canonical_rewrite(name):
    doc, info = read(name)
    assert write_octo(doc, info) == (OCTO / f"{name}.octo").read_bytes()


def test_history():
    data = (OCTO / "history.octo").read_bytes()

    def log(data):
        return [chunk for chunk in chunks(data) if chunk[0][:1] == b"h"]

    def tags(data):
        return [tag for tag, _ in log(data)]

    doc, info = read("history")
    assert write_octo(doc, info) == write_octo(doc, info, history=True) == data
    assert tags(data) == [b"hKEY", b"hIST", b"hKEY", b"hIST"]
    bare = write_octo(doc, info, history=False)
    assert tags(bare) == tags(write_octo(doc)) == []
    assert write_octo(doc, history=False) == write_octo(doc)
    with pytest.raises(TypeError):
        write_octo(doc, info, False)

    # An edit that is not in the log.
    doc.set_opacity(doc.layers()[0].id, 9)
    changed = write_octo(doc, info)
    assert tags(changed) == [*tags(data), b"hIST", b"hKEY"]
    assert log(changed)[:4] == log(data)
    again, marked = read_octo(changed, allow_draft=True)
    assert again == doc
    # A gap right after a gap replaces it.
    again.set_opacity(again.layers()[0].id, 10)
    assert tags(write_octo(again, marked)) == tags(changed)


def test_unknown_chunks():
    doc, info = read("unknown-chunks")
    kept = write_octo(doc, info)
    tags = chunks(kept)
    assert (b"teSt", b"kept") in tags
    assert all(tag != b"teST" for tag, _ in tags)
    bare = [tag for tag, _ in chunks(write_octo(doc))]
    assert b"teSt" not in bare and b"teST" not in bare
    again, _ = read_octo(kept, allow_draft=True)
    assert again == doc


@pytest.mark.parametrize(
    "name, error",
    [
        ("crc", "invalid-octo"),
        ("truncated", "invalid-octo"),
        ("after-end", "invalid-octo"),
        ("tile-order", "invalid-octo"),
        ("reference", "invalid-octo"),
        ("unknown-critical", "unsupported-octo"),
        ("limit", "limit"),
        ("draft", "draft"),
    ],
)
def test_bad_files(name, error):
    with pytest.raises(OctoError) as excinfo:
        read(f"bad/{name}", allow_draft=name != "draft")
    assert code(excinfo) == error


@pytest.mark.parametrize(
    "data, error",
    [
        ((OCTO / "layers.octo").read_bytes(), "draft"),
        (b"", "invalid-octo"),
        (b"hello", "invalid-octo"),
    ],
)
def test_unreadable_data(data, error):
    with pytest.raises(OctoError) as excinfo:
        read_octo(data)
    assert code(excinfo) == error
    assert isinstance(excinfo.value, ValueError)


def test_version_1():
    doc, info = read("v1/studio", allow_draft=False)
    assert info.version == 1
    assert doc.color_mode == "rgba"
    assert doc.frame_durations() == [100]
    np.testing.assert_array_equal(doc.composite(), expected("v1/studio-0"))
    again, again_info = read_octo(write_octo(doc, info), allow_draft=True)
    assert again_info.version == 2
    assert again == doc
    assert again.layers() == doc.layers()


# Edit session


def raises(error, call, *args, **kwargs):
    with pytest.raises(OctoError) as excinfo:
        call(*args, **kwargs)
    assert code(excinfo) == error, excinfo.value


def test_edit_session():
    colors = Palette([(0, 0, 0, 0), (255, 0, 0, 255), (0, 0, 255, 255)])
    doc = Document.with_palette(8, 8, colors, 0)

    assert doc.add_layer("ink", "indexed") == 2
    assert flat(doc.write_indexed(2, 0, 1, 2, [[1, 2]])) == [
        ("cel", 2, 0, None, None, None, None),
        ("pixels", 2, 0, 1, 2, 2, 1),
    ]
    assert doc.composite(0, (0, 2, 4, 1)).ravel().tolist() == [
        0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0
    ]  # fmt: skip
    assert cel(doc, 2, 0) == (1, 2, 2, 1, 255)
    assert doc.cel_pixels(2, 0).tolist() == [[1, 2]]

    assert doc.add_layer("paint", "rgba", below=2) == 5
    green = np.array([[[0, 255, 0, 255]]], dtype=np.uint8)
    assert flat(doc.write_rgba(5, 0, 0, 0, green)) == [
        ("cel", 5, 0, None, None, None, None),
        ("pixels", 5, 0, 0, 0, 1, 1),
    ]
    assert flat(doc.set_opacity(2, 128)) == [("layer", 2, None, None, None, None, None)]
    assert doc.composite(0, (1, 2, 1, 1)).ravel().tolist() == [255, 0, 0, 128]

    assert doc.add_layer("group", "group") == 8
    assert flat(doc.move_layer(2, inside=8)) == [("layers",) + (None,) * 6]
    raises("invalid-move", doc.move_layer, 8, inside=2)
    raises("invalid-move", doc.move_layer, 8, inside=8)

    assert flat(doc.add_frame()) == [("frames",) + (None,) * 6]
    assert flat(doc.set_frame_duration(1, 250)) == [("frames",) + (None,) * 6]
    raises("invalid-argument", doc.set_frame_duration, 1, 0)
    assert flat(doc.undo()) == [("frames",) + (None,) * 6]
    assert doc.can_undo and doc.can_redo
    assert flat(doc.redo()) == [("frames",) + (None,) * 6]

    assert flat(doc.set_locked(2, True)) == [("layer", 2, None, None, None, None, None)]
    raises("locked", doc.write_indexed, 2, 0, 0, 0, [[1]])
    raises("locked", doc.write_rgba, 2, 0, 0, 0, green)
    raises("not-pixel-layer", doc.write_rgba, 8, 0, 0, 0, green)
    raises("format-mismatch", doc.write_indexed, 5, 0, 0, 0, [[1]])
    doc.set_locked(2, False)
    raises("index-out-of-palette", doc.write_indexed, 2, 0, 0, 0, [[5]])
    raises("out-of-bounds", doc.write_indexed, 2, 0, 7, 7, [[1, 1]])

    assert flat(doc.resize_canvas(10, 10, 1, 1)) == [("canvas",) + (None,) * 6]
    assert cel(doc, 2, 0)[:2] == (2, 3)

    raises("index-out-of-palette", doc.set_palette, Palette([(0, 0, 0, 0), (1, 2, 3)]))
    new_colors = Palette([(0, 0, 0, 0), (1, 2, 3, 255), (4, 5, 6, 255)])
    assert flat(doc.set_palette(new_colors)) == [("palette",) + (None,) * 6]
    assert doc.palette == new_colors

    assert flat(doc.rename_layer(2, "line")) == [("layer", 2, None, None, None, None, None)]
    assert flat(doc.set_visible(5, False)) == [("layer", 5, None, None, None, None, None)]
    assert flat(doc.move_frame(0, 1)) == [("frames",) + (None,) * 6]
    assert flat(doc.remove_frame(0)) == [("frames",) + (None,) * 6]
    raises("last-frame", doc.remove_frame, 0)

    assert flat(doc.remove_layer(2)) == [("layers",) + (None,) * 6]
    raises("unknown-layer", doc.remove_layer, 2)
    assert flat(doc.undo()) == [("layers",) + (None,) * 6]
    assert doc.layer(2).name == "line"

    doc.begin_step()
    doc.set_opacity(5, 10)
    doc.set_opacity(2, 20)
    doc.end_step()
    assert flat(doc.undo()) == [
        ("layer", 2, None, None, None, None, None),
        ("layer", 5, None, None, None, None, None),
    ]

    raises("out-of-bounds", doc.composite, 0, (5, 5, 6, 1))
    raises("out-of-bounds", doc.composite, 0, (0, 0, 0, 1))
    raises("frame-out-of-range", doc.composite, 3, (0, 0, 1, 1))
    raises("unknown-layer", doc.set_visible, 999, True)

    again, _ = read_octo(write_octo(doc), allow_draft=True)
    assert again == doc
    assert again.layers() == doc.layers()


# Creation


def test_create():
    doc = Document(4, 4)
    assert doc.palette.colors().tolist() == [[0, 0, 0, 0]]
    assert doc.transparent_index == 0
    assert doc.color_mode == "indexed"
    assert doc.frame_durations() == [100]
    assert doc.layers() == []
    assert not doc.can_undo and not doc.can_redo

    rgba = Document(4, 4, "rgba")
    assert rgba.color_mode == "rgba"
    assert not rgba.can_undo
    assert rgba.add_layer("a") and rgba.layers()[0].kind == "rgba"

    raises("invalid-argument", Document, 0, 4)
    raises("invalid-argument", Document, 8193, 8193)
    raises("invalid-argument", Document, 4, 4, "cmyk")
    raises("index-out-of-palette", Document.with_palette, 4, 4, Palette([(0, 0, 0)]), 1)
    raises("invalid-argument", Document.with_palette, 4, 4, Palette([(0, 0, 0)]), 256)
    opaque = Document.with_palette(4, 4, Palette([(0, 0, 0)]), None)
    assert opaque.transparent_index is None


# Python only: arrays, arguments, values


def test_arrays():
    doc = Document(6, 4, "rgba")
    ink = doc.add_layer("ink", "indexed")
    paint = doc.add_layer("paint", "rgba")
    doc.set_palette(Palette([(0, 0, 0, 0), (9, 9, 9)]))
    doc.write_indexed(ink, 0, 1, 1, np.array([[1, 0, 1]], dtype=np.int64))
    doc.write_rgba(paint, 0, 0, 0, np.full((2, 2, 4), 200, dtype=np.uint8))

    image = doc.composite()
    assert image.dtype == np.uint8 and image.shape == (4, 6, 4)
    # The array takes over the engine's buffer instead of copying it.
    assert not image.flags.owndata and not image.base.flags.owndata
    assert image.flags.writeable
    assert doc.composite(0, (1, 1, 2, 3)).shape == (3, 2, 4)
    indices = doc.cel_pixels(ink, 0)
    assert indices.dtype == np.uint8 and indices.shape == (1, 3)
    pixels = doc.cel_pixels(paint, 0)
    assert pixels.dtype == np.uint8 and pixels.shape == (2, 2, 4)
    # A copy: changing it changes nothing.
    pixels[:] = 0
    assert doc.cel_pixels(paint, 0)[0, 0].tolist() == [200] * 4
    group = doc.add_layer("g", "group")
    assert doc.cel_pixels(group, 0) is None
    assert doc.cel(group, 0) is None
    assert doc.cel_pixels(ink, 0) is not None

    # A non-contiguous view and any integer type work.
    view = np.full((4, 4, 4), 7, dtype=np.uint8)[::2, ::2]
    doc.write_rgba(paint, 0, 4, 2, view)
    assert doc.cel_pixels(paint, 0).shape == (4, 6, 4)
    doc.write_indexed(ink, 0, 0, 0, np.array([[1]], dtype=np.uint16))

    # An empty write changes nothing.
    assert doc.write_indexed(ink, 0, 0, 0, np.zeros((0, 3), dtype=np.uint8)) == []
    assert doc.write_rgba(paint, 0, 0, 0, np.zeros((2, 0, 4), dtype=np.uint8)) == []

    with pytest.raises(TypeError):
        doc.write_indexed(ink, 0, 0, 0, np.zeros((1, 1), dtype=np.float32))
    with pytest.raises(TypeError):
        doc.write_rgba(paint, 0, 0, 0, np.zeros((1, 1, 4), dtype=np.int64))
    raises("invalid-argument", doc.write_indexed, ink, 0, 0, 0, np.zeros((1, 1, 1), dtype=np.uint8))
    raises("invalid-argument", doc.write_rgba, paint, 0, 0, 0, np.zeros((1, 1, 3), dtype=np.uint8))
    raises("index-out-of-palette", doc.write_indexed, ink, 0, 0, 0, [[256]])
    raises("index-out-of-palette", doc.write_indexed, ink, 0, 0, 0, [[-1]])
    raises("invalid-argument", doc.write_indexed, ink, 0, 0, 0, [[1], [1, 1]])


def test_blend_modes():
    doc, _ = read("blend")
    modes = [(layer.name, layer.blend_mode) for layer in doc.layers()]
    assert modes[1:12] == [
        ("Normal", "normal"),
        ("Multiply", "multiply"),
        ("Screen", "screen"),
        ("Overlay", "overlay"),
        ("Darken", "darken"),
        ("Lighten", "lighten"),
        ("HardLight", "hard-light"),
        ("Difference", "difference"),
        ("Exclusion", "exclusion"),
        ("Addition", "addition"),
        ("Subtract", "subtract"),
    ]
    assert modes[-6:] == [
        ("group", "multiply"),
        ("base", "normal"),
        ("light", "screen"),
        ("fade", "normal"),
        ("patch", "normal"),
        ("shadow", "multiply"),
    ]
    # blend.octo has a layer in every mode of the engine, and every mode has a name that
    # set_blend_mode takes back.
    names = sorted({mode for _, mode in modes})
    assert len(names) == 11
    back = doc.layers()[0].id
    for name in names:
        doc.set_blend_mode(back, name)
        assert doc.layer(back).blend_mode == name

    doc = Document(1, 1, "rgba")
    back = doc.add_layer("back")
    doc.write_rgba(back, 0, 0, 0, np.array([[[200, 100, 0, 255]]], dtype=np.uint8))
    top = doc.add_layer("top")
    doc.write_rgba(top, 0, 0, 0, np.array([[[128, 128, 128, 255]]], dtype=np.uint8))
    assert flat(doc.set_blend_mode(top, "multiply")) == [("layer", top) + (None,) * 5]
    assert doc.set_blend_mode(top, "multiply") == []
    assert doc.layer(top).blend_mode == "multiply"
    assert doc.composite().ravel().tolist() == [100, 50, 0, 255]
    doc.undo()
    assert doc.layer(top).blend_mode == "normal"
    for bad in ["color-dodge", "Multiply", "hard_light", ""]:
        raises("invalid-argument", doc.set_blend_mode, top, bad)


def test_argument_errors():
    doc = Document(4, 4)
    ink = doc.add_layer("ink")
    for call in [
        lambda: doc.set_opacity(ink, 256),
        lambda: doc.set_opacity(ink, -1),
        lambda: doc.layer(-1),
        lambda: doc.layer(2**32),
        lambda: doc.cel(ink, -1),
        lambda: doc.write_indexed(ink, 0, -1, 0, [[1]]),
        lambda: doc.composite(0, (-1, 0, 1, 1)),
        lambda: doc.resize_canvas(4, 4, 2**31, 0),
        lambda: doc.set_frame_duration(0, 2**32),
        lambda: doc.add_layer("x", "cmyk"),
        lambda: doc.add_frame(-1),
    ]:
        with pytest.raises(OctoError) as excinfo:
            call()
        assert code(excinfo) == "invalid-argument"
    raises("unknown-layer", doc.layer, 0)
    raises("unknown-layer", doc.add_layer, "x", above=99)
    raises("frame-out-of-range", doc.cel, ink, 1)
    raises("frame-out-of-range", doc.cel_pixels, ink, 1)
    raises("frame-out-of-range", doc.add_frame, 5)
    with pytest.raises(TypeError):
        doc.add_layer("x", above=ink, below=ink)
    with pytest.raises(TypeError):
        doc.move_layer(ink, inside=ink, above=ink)
    with pytest.raises(TypeError):
        doc.set_visible(ink, 1)
    with pytest.raises(TypeError):
        doc.layer(1.5)
    with pytest.raises(TypeError):
        read_octo("not bytes")
    assert doc.layers()[0].opacity == 255


HUGE = [2**63, -(2**63) - 1, 2**70, -(2**200)]


def integer_calls(value):
    """Calls that take value where octobit expects an integer."""
    doc = Document(4, 4)
    ink = doc.add_layer("ink")
    palette = Palette([(0, 0, 0, 0), (9, 9, 9)])
    canvas = octobit.Canvas(4, 4, palette)
    image = np.zeros((1, 1, 4), dtype=np.uint8)
    return [
        lambda: Document(value, 4),
        lambda: Document.with_palette(4, 4, palette, value),
        lambda: doc.layer(value),
        lambda: doc.cel(ink, value),
        lambda: doc.cel_pixels(value, 0),
        lambda: doc.composite(value),
        lambda: doc.composite(0, (0, 0, value, 1)),
        lambda: doc.add_layer("x", above=value),
        lambda: doc.move_layer(ink, inside=value),
        lambda: doc.set_opacity(ink, value),
        lambda: doc.add_frame(value),
        lambda: doc.move_frame(0, value),
        lambda: doc.set_frame_duration(0, value),
        lambda: doc.write_indexed(ink, 0, value, 0, [[1]]),
        lambda: doc.write_rgba(ink, value, 0, 0, image),
        lambda: doc.resize_canvas(4, 4, offset_x=value),
        lambda: octobit.Canvas(4, value, palette),
        lambda: octobit.Canvas(4, 4, palette, fill=value),
        lambda: canvas.get(value, 0),
        lambda: canvas.diff_rect(canvas, 0, 0, value, 1),
        lambda: canvas.upscale(value),
        lambda: canvas.outline(value, 0),
        lambda: canvas.template(image, value, 1),
        lambda: palette.index_of((value, 0, 0)),
        lambda: octobit.generate_palette(image, value),
        lambda: octobit.mask(value, 4, "full"),
        lambda: octobit.line(0, 0, value, 0),
        lambda: octobit.Template([[1]], value, 0),
        lambda: octobit.Template([[1]], 0, 0, skip=value),
        lambda: octobit.replay(canvas, [[0, 0, 1]], value),
    ]


@pytest.mark.parametrize("value", HUGE)
def test_integers_outside_int64_raise_octo_error(value):
    for call in integer_calls(value):
        with pytest.raises(OctoError) as excinfo:
            call()
        assert code(excinfo) == "invalid-argument"
        assert "-2^63 to 2^63-1" in str(excinfo.value)
        # Python 3.11 and newer name the argument in a note.
        notes = getattr(excinfo.value, "__notes__", ["while processing"])
        assert notes[0].startswith("while processing")


def test_default_integer_arguments():
    doc = Document(4, 4, "rgba")
    assert doc.composite().shape == (4, 4, 4)
    assert doc.resize_canvas(5, 4) != []
    assert octobit.Canvas(1, 1, Palette([(0, 0, 0)])).get(0, 0) == 0
    assert "fill=0" in octobit.Canvas.__text_signature__
    assert "frame=0" in Document.composite.__text_signature__
    assert "offset_x=0, offset_y=0" in Document.resize_canvas.__text_signature__


def test_keyword_writes():
    doc = Document(4, 4)
    ink = doc.add_layer("ink")
    doc.set_palette(Palette([(0, 0, 0, 0), (9, 9, 9)]))
    doc.write_indexed(layer=ink, frame=0, x=3, y=1, pixels=[[1]])
    assert cel(doc, ink, 0) == (3, 1, 1, 1, 255)
    paint = doc.add_layer("paint", "rgba")
    doc.write_rgba(paint, 0, x=0, y=2, image=np.full((1, 1, 4), 255, dtype=np.uint8))
    assert cel(doc, paint, 0) == (0, 2, 1, 1, 255)


def test_read_octo_takes_any_byte_buffer():
    data = (OCTO / "layers.octo").read_bytes()
    doc, _ = read_octo(data, allow_draft=True)
    for buffer in [
        bytearray(data),
        memoryview(data),
        memoryview(bytearray(data)),
        np.frombuffer(data, dtype=np.uint8),
        memoryview(b"xx" + data)[2:],
    ]:
        again, info = read_octo(buffer, allow_draft=True)
        assert again == doc and info.version == 2
    with pytest.raises(OctoError) as excinfo:
        read_octo(bytearray(b"hello"))
    assert code(excinfo) == "invalid-octo"
    with pytest.raises(OctoError) as excinfo:
        read_octo(memoryview(b""))
    assert code(excinfo) == "invalid-octo"
    # Not a buffer, not contiguous, or items wider than a byte.
    for value in ["text", 7, [1, 2], memoryview(data)[::2], np.zeros(4, dtype=np.int32)]:
        with pytest.raises(TypeError):
            read_octo(value, allow_draft=True)


def test_read_octo_keeps_a_bytearray_exported_only_while_reading():
    data = bytearray((OCTO / "layers.octo").read_bytes())
    read_octo(data, allow_draft=True)
    data.extend(b"more")  # no buffer export left behind


def test_clipped_children_and_remove_layer():
    doc = Document(4, 4)
    base = doc.add_layer("base")
    shade = doc.add_layer("shade", inside=base)
    assert doc.layer(base).children == (shade,)
    assert doc.layer(shade).parent == base
    doc.remove_layer(base)
    assert doc.layers() == []
    raises("unknown-layer", doc.layer, shade)


def test_missing_frames():
    doc = Document(4, 4)
    ink = doc.add_layer("ink", "indexed")
    paint = doc.add_layer("paint", "rgba")
    image = np.zeros((1, 1, 4), dtype=np.uint8)
    raises("frame-out-of-range", doc.composite, 1)
    raises("frame-out-of-range", doc.write_indexed, ink, 1, 0, 0, [[0]])
    raises("frame-out-of-range", doc.write_rgba, paint, 1, 0, 0, image)


def test_step_context_manager():
    doc = Document(4, 4, "rgba")
    ink = doc.add_layer("ink")
    with doc.step():
        doc.set_opacity(ink, 1)
        doc.set_opacity(ink, 2)
    assert doc.undo() == doc.redo()
    assert doc.layer(ink).opacity == 2

    with pytest.raises(ZeroDivisionError):
        with doc.step():
            doc.set_opacity(ink, 3)
            doc.set_opacity(ink, 4)
            1 / 0
    # The step ended: the next edit is a step of its own.
    doc.set_visible(ink, False)
    doc.undo()
    assert doc.layer(ink).opacity == 4
    doc.undo()
    assert doc.layer(ink).opacity == 2


class Reader:
    """Composites a document over and over in another thread, inside a with block."""

    def __init__(self, doc):
        self.doc = doc
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)

    def run(self):
        while not self.stop.is_set():
            self.doc.composite()

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stop.set()
        self.thread.join()


def wait_for_read(doc, layer):
    """Returns while another thread reads the document: only then does an edit raise."""
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            doc.set_locked(layer, False)  # changes nothing
        except RuntimeError:
            return
    pytest.fail("no other thread reads the document")


@pytest.mark.parametrize("leave", ["with", "end_step"])
def test_step_ends_while_another_thread_reads(leave):
    doc = Document(1500, 1500, "rgba")
    ink = doc.add_layer("before")
    doc.write_rgba(ink, 0, 0, 0, np.full((1500, 1500, 4), 255, dtype=np.uint8))
    step = doc.step()
    step.__enter__()
    doc.rename_layer(ink, "step")
    # The reader starts over at once, so leaving the block has to get ahead of it.
    with Reader(doc):
        wait_for_read(doc, ink)
        if leave == "with":
            step.__exit__(None, None, None)
        else:
            doc.end_step()
    for name in ["one", "two", "three"]:
        doc.rename_layer(ink, name)
    doc.undo()
    assert doc.layer(ink).name == "two"
    doc.undo()
    doc.undo()
    assert doc.layer(ink).name == "step"
    doc.undo()
    assert doc.layer(ink).name == "before"


def test_the_error_of_a_step_wins_over_a_reader():
    doc = Document(1500, 1500, "rgba")
    ink = doc.add_layer("before")
    doc.write_rgba(ink, 0, 0, 0, np.full((1500, 1500, 4), 255, dtype=np.uint8))
    for _ in range(3):
        reader = Reader(doc)
        try:
            with pytest.raises(ZeroDivisionError) as excinfo:
                with doc.step():
                    doc.rename_layer(ink, "step")
                    reader.__enter__()
                    wait_for_read(doc, ink)
                    1 / 0
        finally:
            reader.__exit__()
        assert excinfo.value.__context__ is None
        doc.rename_layer(ink, "after")
        doc.undo()
        assert doc.layer(ink).name == "step"
        doc.undo()
        assert doc.layer(ink).name == "before"


def test_step_ends_while_other_threads_write_files():
    doc = Document(600, 600, "rgba")
    ink = doc.add_layer("before")
    noise = np.random.default_rng(1).integers(0, 256, (600, 600, 4), dtype=np.uint8)
    doc.write_rgba(ink, 0, 0, 0, noise)
    files = []
    step = doc.step()
    step.__enter__()
    doc.rename_layer(ink, "step")
    threads = [threading.Thread(target=lambda: files.append(write_octo(doc))) for _ in range(4)]
    for thread in threads:
        thread.start()
    wait_for_read(doc, ink)
    step.__exit__(None, None, None)
    for thread in threads:
        thread.join()
    assert files == [write_octo(doc)] * 4
    doc.undo()
    assert doc.layer(ink).name == "before"


def test_step_left_inside_an_edit_fails_instead_of_hanging():
    doc = Document(4, 4)
    ink = doc.add_layer("ink")
    step = doc.step()
    step.__enter__()

    class Index:
        def __index__(self):
            step.__exit__(None, None, None)
            return 1

    with pytest.raises(RuntimeError):
        doc.set_opacity(ink, Index())

    class Pixels:
        """Converts itself, as arrays of other libraries do, and leaves the step."""

        def __array__(self, dtype=None, copy=None):
            step.__exit__(None, None, None)
            return np.zeros((1, 1), dtype=np.uint8)

    doc.write_indexed(ink, 0, 0, 0, Pixels())
    doc.undo()
    assert doc.can_redo


def test_values():
    doc = Document(4, 4)
    ink = doc.add_layer("ink 'one'")
    change = doc.set_opacity(ink, 9)[0]
    assert change == doc.set_opacity(ink, 10)[0]
    assert len({change, doc.set_opacity(ink, 11)[0]}) == 1
    assert repr(change) == "Change(kind='layer', layer=2, frame=None, rect=None)"
    layer = doc.layer(ink)
    assert repr(layer) == (
        "Layer(id=2, name=\"ink 'one'\", kind='indexed', visible=True, locked=False, "
        "opacity=11, blend_mode='normal', parent=None, children=())"
    )
    doc.write_indexed(ink, 0, 1, 1, [[0, 0]])
    assert doc.cel(ink, 0) is None
    with pytest.raises(AttributeError):
        layer.name = "x"
    assert repr(doc) == "Document(width=4, height=4, color_mode='indexed', frame_count=1)"
    _, info = read("layers")
    assert repr(info) == "OctoInfo(version=2)"
    assert isinstance(info, OctoInfo)
    assert doc != Document(4, 4)
    assert doc != "a document"
    with pytest.raises(TypeError):
        hash(doc)


def test_ids_survive_a_round_trip():
    doc, info = read("layers")
    again, _ = read_octo(write_octo(doc, info), allow_draft=True)
    assert again.layers() == doc.layers()
    assert again.add_layer("new") == doc.add_layer("new")


# Codes of the older API


@pytest.mark.parametrize(
    "call, error",
    [
        (lambda: Palette([]), "invalid-palette"),
        (lambda: Palette([(0, 0, 0)] * 257), "invalid-palette"),
        (lambda: Palette([(0, 0, 300)]), "invalid-argument"),
        (lambda: octobit.Canvas(0, 1, Palette([(0, 0, 0)])), "invalid-argument"),
        (lambda: octobit.Canvas(1, 1, Palette([(0, 0, 0)]), fill=1), "index-out-of-palette"),
        (lambda: octobit.Canvas(1, 1, Palette([(0, 0, 0)])).get(1, 0), "out-of-bounds"),
        (lambda: octobit.Canvas.from_png(b"nope"), "invalid-png"),
        (lambda: octobit.decode_png(b"nope"), "invalid-png"),
        (lambda: Palette.read_gpl("nope"), "invalid-palette-file"),
        (lambda: octobit.mask(1, 1, "hexagon"), "invalid-argument"),
    ],
)
def test_old_errors_have_codes(call, error):
    with pytest.raises(OctoError) as excinfo:
        call()
    assert code(excinfo) == error


def test_code_of_an_error_raised_in_python():
    assert OctoError("mine").code is None
    assert str(OctoError("mine")) == "mine"


# Properties: seeded random edit sequences


def random_edits(doc, rng, count):
    """Applies `count` random edits, some of them invalid, and returns how many undo steps
    they recorded: one for each edit that reported changes."""
    steps = 0
    for _ in range(count):
        op = int(rng.integers(0, 16))
        kinds = {layer.id: layer.kind for layer in doc.layers()}
        ids = list(kinds) + [999]
        layer = int(rng.choice(ids))
        # Mostly valid values, so most edits succeed and some fail.
        wanted = "indexed" if op <= 3 else "rgba"
        matching = [id for id, kind in kinds.items() if kind == wanted]
        if op <= 6 and matching and rng.random() < 0.8:
            layer = int(rng.choice(matching))
        frame = int(rng.integers(0, doc.frame_count + (op % 5 == 0)))
        x, y = (int(v) for v in rng.integers(0, 4, size=2))
        h, w = (int(v) for v in rng.integers(0, 4, size=2))
        try:
            if op <= 3:
                pixels = rng.integers(0, 4, size=(h, w))
                changes = doc.write_indexed(layer, frame, x, y, pixels)
            elif op <= 6:
                image = rng.integers(0, 256, size=(h, w, 4), dtype=np.uint8)
                changes = doc.write_rgba(layer, frame, x, y, image)
            elif op == 7:
                changes = doc.add_frame(int(rng.integers(0, doc.frame_count + 1)))
            elif op == 8:
                changes = doc.remove_frame(frame)
            elif op == 9:
                changes = doc.set_opacity(layer, int(rng.integers(0, 256)))
            elif op == 10:
                changes = doc.move_layer(layer, inside=int(rng.choice(ids)))
            elif op == 11:
                kind = str(rng.choice(["indexed", "rgba", "group"]))
                doc.add_layer("new", kind, above=layer)
                changes = ["added"]
            elif op == 12:
                changes = doc.set_frame_duration(frame, int(rng.integers(0, 70000)))
            elif op == 13:
                width, height = (int(v) for v in rng.integers(4, 12, size=2))
                changes = doc.resize_canvas(width, height, x - 2, y - 2)
            elif op == 14:
                changes = doc.remove_layer(layer)
            else:
                changes = doc.set_visible(layer, bool(rng.integers(0, 2)))
        except OctoError as e:
            assert e.code is not None
            continue
        steps += 1 if changes else 0
    return steps


@pytest.mark.parametrize("seed", range(25))
def test_round_trip_and_undo_properties(seed):
    rng = np.random.default_rng(seed)
    colors = Palette([(0, 0, 0, 0), (255, 0, 0), (0, 255, 0), (0, 0, 255)])
    doc = Document.with_palette(8, 8, colors, 0)
    for kind in ["indexed", "rgba", "group"]:
        doc.add_layer(kind, kind)
    random_edits(doc, rng, 10)
    start, _ = read_octo(write_octo(doc), allow_draft=True)
    assert start == doc
    start_layers = doc.layers()
    frames = [doc.composite(f) for f in range(doc.frame_count)]

    steps = random_edits(doc, rng, 40)
    # Writing and reading gives an equal document with the same layers and pictures.
    again, _ = read_octo(write_octo(doc), allow_draft=True)
    assert again == doc
    assert again.layers() == doc.layers()
    for f in range(doc.frame_count):
        np.testing.assert_array_equal(again.composite(f), doc.composite(f))

    # Undoing every step since the start gives the start back, and redoing gives the end.
    end = again
    for _ in range(steps):
        assert doc.undo() != []
    assert doc == start
    assert doc.layers() == start_layers
    for f in range(doc.frame_count):
        np.testing.assert_array_equal(doc.composite(f), frames[f])
    for _ in range(steps):
        assert doc.redo() != []
    assert doc == end
    assert not doc.can_redo
