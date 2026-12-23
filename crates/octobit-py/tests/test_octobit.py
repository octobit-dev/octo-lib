from pathlib import Path

import numpy as np
import pytest

import octobit
from octobit import Canvas, OctoError, Palette

GOLDEN = Path(__file__).resolve().parents[3] / "tests" / "golden"

BLACK = (0, 0, 0, 255)
WHITE = (255, 255, 255, 255)
RED = (230, 40, 40, 255)


@pytest.fixture
def palette():
    return Palette([BLACK, WHITE, RED])


# Palette


def test_palette_from_tuples_and_arrays():
    from_tuples = Palette([(0, 0, 0), (255, 255, 255, 128)])
    from_rgb = Palette(np.array([[0, 0, 0], [255, 255, 255]], dtype=np.uint8))
    from_rgba = Palette(np.array([[0, 0, 0, 255], [255, 255, 255, 128]]))

    assert len(from_tuples) == 2
    assert from_tuples == from_rgba
    assert from_tuples != from_rgb
    colors = from_tuples.colors()
    assert colors.dtype == np.uint8
    assert colors.tolist() == [[0, 0, 0, 255], [255, 255, 255, 128]]
    assert repr(from_rgb) == "Palette([(0, 0, 0, 255), (255, 255, 255, 255)])"


def test_palette_index_of(palette):
    assert palette.index_of((255, 255, 255)) == 1
    assert palette.index_of(RED) == 2
    assert palette.index_of((255, 255, 255, 0)) is None
    with pytest.raises(OctoError):
        palette.index_of((1, 2))
    with pytest.raises(OctoError):
        palette.index_of((256, 0, 0))


def test_invalid_palettes():
    with pytest.raises(OctoError):
        Palette([])
    with pytest.raises(OctoError):
        Palette([(0, 0, 0)] * 257)
    with pytest.raises(OctoError):
        Palette([(0, 0)])
    with pytest.raises(OctoError):
        Palette([(0, 0, 300)])
    with pytest.raises(TypeError):
        Palette(np.zeros((2, 3), dtype=np.float32))
    with pytest.raises(TypeError):
        Palette([(0.5, 0, 0)])
    assert issubclass(OctoError, ValueError)


# Canvas


def test_new_canvas(palette):
    canvas = Canvas(8, 6, palette, fill=2)

    assert (canvas.width, canvas.height) == (8, 6)
    assert canvas.palette == palette
    pixels = canvas.pixels()
    assert pixels.shape == (6, 8)
    assert pixels.dtype == np.uint8
    assert (pixels == 2).all()
    assert repr(canvas) == "Canvas(width=8, height=6, colors=3)"


@pytest.mark.parametrize(
    "width, height, fill", [(0, 4, 0), (4, -1, 0), (2**32, 1, 0), (4, 4, 3), (4, 4, -1)]
)
def test_invalid_canvases(palette, width, height, fill):
    with pytest.raises(OctoError):
        Canvas(width, height, palette, fill)


def test_apply_returns_the_rectangle(palette):
    canvas = Canvas(8, 6, palette)

    rect = canvas.apply(np.array([[2, 1, 1], [5, 3, 1], [4, 4, 0]]))

    assert rect == (2, 1, 4, 4)
    assert canvas.get(2, 1) == 1
    assert canvas.get(5, 3) == 1
    assert canvas.apply([]) is None
    assert canvas.apply(np.zeros((0, 3), dtype=np.uint32)) is None


def test_apply_accepts_tuples_and_any_integer_type(palette):
    canvas = Canvas(4, 4, palette)

    assert canvas.apply([(0, 0, 1), (0, 0, 2)]) == (0, 0, 1, 1)
    assert canvas.get(0, 0) == 2
    for dtype in (np.uint8, np.int32, np.uint32, np.int64):
        canvas.apply(np.array([[1, 1, 1]], dtype=dtype))
    assert canvas.get(1, 1) == 1
    # A non-contiguous view works too.
    wide = np.array([[2, 9, 2, 9, 1, 9]])
    canvas.apply(wide[:, ::2])
    assert canvas.get(2, 2) == 1


def test_apply_is_all_or_nothing(palette):
    canvas = Canvas(4, 4, palette)
    before = canvas.pixels()

    with pytest.raises(OctoError, match="change 1"):
        canvas.apply([(0, 0, 1), (4, 0, 1)])
    with pytest.raises(OctoError, match="palette"):
        canvas.apply([(0, 0, 1), (1, 1, 3)])
    with pytest.raises(OctoError):
        canvas.apply([(0, 0, 1), (-1, 0, 1)])
    with pytest.raises(OctoError):
        canvas.apply(np.zeros((2, 2), dtype=np.int64))
    with pytest.raises(OctoError):
        canvas.apply([(0, 0, 1), (1, 1)])
    with pytest.raises(TypeError):
        canvas.apply(np.zeros((1, 3), dtype=np.float64))

    assert (canvas.pixels() == before).all()


def test_get_outside_the_canvas(palette):
    canvas = Canvas(4, 4, palette)
    with pytest.raises(OctoError):
        canvas.get(4, 0)
    with pytest.raises(OctoError):
        canvas.get(0, -1)


def test_pixels_are_a_copy(palette):
    canvas = Canvas(2, 2, palette)
    pixels = canvas.pixels()
    pixels[0, 0] = 1
    assert canvas.get(0, 0) == 0


def test_from_array_round_trip(palette):
    array = np.array([[0, 1, 2], [2, 1, 0]], dtype=np.uint8)

    canvas = Canvas.from_array(array, palette)

    assert (canvas.width, canvas.height) == (3, 2)
    assert (canvas.pixels() == array).all()
    assert Canvas.from_array(array.astype(np.int64), palette) == canvas
    transposed = Canvas.from_array(array.T, palette)
    assert (transposed.get(1, 0), transposed.get(0, 1)) == (2, 1)
    with pytest.raises(OctoError):
        Canvas.from_array(np.array([[0, 3]]), palette)
    with pytest.raises(OctoError):
        Canvas.from_array(np.array([[0, 3]], dtype=np.uint8), palette)
    with pytest.raises(OctoError):
        Canvas.from_array(np.zeros(4, dtype=np.uint8), palette)
    with pytest.raises(OctoError):
        Canvas.from_array(np.zeros((0, 4), dtype=np.uint8), palette)


def test_diff_then_apply_gives_the_other_canvas(palette):
    rng = np.random.default_rng(7)
    old = Canvas.from_array(rng.integers(0, 3, (16, 24)), palette)
    new = Canvas.from_array(rng.integers(0, 3, (16, 24)), palette)

    changes = old.diff(new)

    assert changes.dtype == np.uint32
    assert changes.shape[1] == 3
    copy = old.copy()
    copy.apply(changes)
    assert copy == new
    assert old != new
    assert old.diff(old).shape == (0, 3)
    with pytest.raises(OctoError):
        old.diff(Canvas(2, 2, palette))


def test_png_round_trip(palette):
    canvas = Canvas(5, 3, palette)
    canvas.apply([(4, 2, 1), (0, 1, 2)])

    data = canvas.to_png()

    assert isinstance(data, bytes)
    assert Canvas.from_png(data) == canvas
    rgba = octobit.decode_png(data)
    assert rgba.shape == (3, 5, 4)
    assert rgba.dtype == np.uint8
    assert tuple(rgba[2, 4]) == WHITE
    assert tuple(rgba[1, 0]) == RED
    with pytest.raises(OctoError):
        Canvas.from_png(b"nope")
    with pytest.raises(OctoError):
        octobit.decode_png(b"nope")


# Template, checked against the golden files of octobit-pixel.


@pytest.mark.parametrize("dither", ["none", "bayer", "floyd-steinberg"])
def test_template_matches_the_golden_image(dither):
    photo = octobit.decode_png((GOLDEN / "pixel" / "sweep.png").read_bytes())
    expected = Canvas.from_png(
        (GOLDEN / "pixel" / f"sweep-48x32-{dither}.png").read_bytes()
    )

    template = expected.template(photo, 48, 32, dither)

    assert (template.pixels() == expected.pixels()).all()
    assert template.palette == expected.palette


def test_template_keeps_the_size(palette):
    image = np.zeros((2, 3, 4), dtype=np.uint8)
    image[..., 3] = 255
    image[0, 0] = RED

    template = Canvas(1, 1, palette).template(image, 3, 2)

    assert template.pixels().tolist() == [[2, 0, 0], [0, 0, 0]]


def test_template_rejects_bad_input(palette):
    canvas = Canvas(1, 1, palette)
    image = np.zeros((2, 2, 4), dtype=np.uint8)
    with pytest.raises(OctoError):
        canvas.template(image, 1, 1, "sierra")
    with pytest.raises(OctoError):
        canvas.template(image, 4, 4)
    with pytest.raises(OctoError):
        canvas.template(np.zeros((2, 2, 3), dtype=np.uint8), 1, 1)
    with pytest.raises(TypeError):
        canvas.template(image.astype(np.float32), 1, 1)


# Replay


def events(palette, count, size=(10, 8), seed=1):
    rng = np.random.default_rng(seed)
    width, height = size
    return np.stack(
        [
            rng.integers(0, width, count),
            rng.integers(0, height, count),
            rng.integers(0, len(palette), count),
        ],
        axis=1,
    )


@pytest.mark.parametrize("every", [1, 3, 10, 25, 1000])
def test_replay_chunks(palette, every):
    canvas = Canvas(10, 8, palette)
    changes = events(palette, 25)

    snapshots = list(octobit.replay(canvas, changes, every))

    counts = [applied for applied, _ in snapshots]
    assert counts == list(range(every, 25, every)) + [25]
    whole = canvas.copy()
    whole.apply(changes)
    assert (snapshots[-1][1] == whole.pixels()).all()
    # Each snapshot equals applying the prefix at once.
    for applied, pixels in snapshots:
        prefix = canvas.copy()
        prefix.apply(changes[:applied])
        assert (pixels == prefix.pixels()).all()


def test_replay_leaves_the_canvas_and_snapshots_alone(palette):
    canvas = Canvas(10, 8, palette)
    changes = events(palette, 40)

    snapshots = list(octobit.replay(canvas, changes, every=10))

    assert (canvas.pixels() == 0).all()
    first = snapshots[0][1]
    first[...] = 0
    assert not (snapshots[-1][1] == 0).all()
    assert snapshots[0][1].shape == (8, 10)
    assert snapshots[0][1].dtype == np.uint8


def test_replay_of_nothing(palette):
    assert list(octobit.replay(Canvas(2, 2, palette), [], 5)) == []


def test_replay_raises_on_an_invalid_chunk(palette):
    canvas = Canvas(4, 4, palette)
    changes = np.array([[0, 0, 1], [1, 1, 1], [9, 9, 1], [2, 2, 1]])

    replay = octobit.replay(canvas, changes, every=2)

    applied, pixels = next(replay)
    assert applied == 2
    with pytest.raises(OctoError, match="change 2"):
        next(replay)
    with pytest.raises(OctoError):
        octobit.replay(canvas, changes, every=0)
    assert isinstance(replay, octobit.Replay)
