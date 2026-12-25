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


def load(path):
    return Canvas.from_png((GOLDEN / path).read_bytes())


def fill(pixels, x0, y0, x1, y1, index):
    """Sets pixels[y0:y1, x0:x1], end exclusive, like the Rust golden tests."""
    pixels[y0:y1, x0:x1] = index


# Regions, checked against the golden files of octobit-core.


@pytest.mark.parametrize("connectivity", ["four", "eight"])
def test_regions_match_the_golden_images(connectivity):
    canvas = load("core/regions-input.png")
    expected = load(f"core/regions-{connectivity}.png")

    labels, table = canvas.regions(connectivity)

    assert labels.dtype == np.uint32
    assert labels.shape == (canvas.height, canvas.width)
    assert ((labels % 12) == expected.pixels()).all()
    # The table agrees with the labels and the pixels.
    pixels = canvas.pixels()
    sizes = np.bincount(labels.ravel(), minlength=len(table))
    assert (table[:, 1] == sizes).all()
    for label, (index, size, x, y, width, height) in enumerate(table):
        ys, xs = np.nonzero(labels == label)
        assert (pixels[ys, xs] == index).all()
        assert (xs.min(), ys.min()) == (x, y)
        assert (xs.max() - x + 1, ys.max() - y + 1) == (width, height)


def test_regions_of_a_small_canvas(palette):
    # 0 0 1
    # 0 1 0
    canvas = Canvas.from_array([[0, 0, 1], [0, 1, 0]], palette)

    labels, table = canvas.regions()

    assert labels.tolist() == [[0, 0, 1], [0, 2, 3]]
    assert table.dtype == np.uint32
    assert table.tolist() == [
        [0, 3, 0, 0, 2, 2],
        [1, 1, 2, 0, 1, 1],
        [1, 1, 1, 1, 1, 1],
        [0, 1, 2, 1, 1, 1],
    ]
    labels, table = canvas.regions("eight")
    assert labels.tolist() == [[0, 0, 1], [0, 1, 0]]
    assert table[:, 1].tolist() == [4, 2]
    with pytest.raises(OctoError):
        canvas.regions("six")
    with pytest.raises(TypeError):
        canvas.regions(4)


# Lint, checked against the golden files of octobit-lint.


def hex_color(value, alpha=255):
    return ((value >> 16) & 255, (value >> 8) & 255, value & 255, alpha)


LINT_PALETTE = [(0, 0, 0, 0)] + [
    hex_color(c) for c in (0x1D2B53, 0x29ADFF, 0xFFF1E8, 0xFF004D, 0x000000)
]
LINT_EXTENDED = LINT_PALETTE + [hex_color(0x2AADFF), (0x1D, 0x2B, 0x53, 200)]


def test_lint_matches_the_golden_images():
    image = octobit.decode_png((GOLDEN / "lint" / "sprite.png").read_bytes())
    extended = np.array(LINT_EXTENDED, dtype=np.uint8)
    # The palette index of every pixel, found with NumPy.
    matches = (image[:, :, None, :] == extended[None, None, :, :]).all(axis=3)
    assert (matches.sum(axis=2) == 1).all()
    indexed = Canvas.from_array(matches.argmax(axis=2), Palette(extended))

    orphans = octobit.orphan_pixels(indexed)
    off = octobit.off_palette(image, Palette(LINT_PALETTE))

    assert orphans.dtype == off.dtype == np.uint32
    assert orphans.tolist() == [[31, 0], [5, 4], [14, 10], [27, 12], [21, 14], [20, 17]]
    assert off.tolist() == [[14, 10], [27, 12], [16, 16], [17, 16]]

    # The overlay of the Rust test: the sprite dimmed, then one marker per rule and one for
    # both.
    dimmed = [
        (24, 24, 24) if a == 0 else (r // 3 + 32, g // 3 + 32, b // 3 + 32)
        for r, g, b, a in LINT_EXTENDED
    ]
    markers = [hex_color(c) for c in (0xFFEC27, 0x00E436, 0xFFFFFF)]
    orphan_marker, off_marker, both_marker = range(8, 11)
    overlay = indexed.pixels()
    overlay[orphans[:, 1], orphans[:, 0]] = orphan_marker
    both = (overlay[off[:, 1], off[:, 0]] == orphan_marker)
    overlay[off[:, 1], off[:, 0]] = np.where(both, both_marker, off_marker)

    expected = load("lint/findings.png")
    assert Canvas.from_array(overlay, Palette(dimmed + markers)) == expected


def test_lint_rules(palette):
    canvas = Canvas(4, 3, palette)
    canvas.apply([(1, 1, 1), (3, 2, 2)])

    assert octobit.orphan_pixels(canvas).tolist() == [[1, 1], [3, 2]]
    assert octobit.orphan_pixels(Canvas(1, 1, palette)).shape == (0, 2)
    rgba = octobit.decode_png(canvas.to_png())
    assert octobit.off_palette(rgba, palette).shape == (0, 2)
    assert octobit.off_palette(rgba, Palette([BLACK, WHITE])).tolist() == [[3, 2]]
    assert (octobit.ORPHAN_PIXEL, octobit.OFF_PALETTE) == ("orphan-pixel", "off-palette")


def test_lint_rejects_bad_input(palette):
    with pytest.raises(OctoError):
        octobit.off_palette(np.zeros((2, 2, 3), dtype=np.uint8), palette)
    with pytest.raises(OctoError):
        octobit.off_palette(np.zeros((0, 2, 4), dtype=np.uint8), palette)
    with pytest.raises(TypeError):
        octobit.off_palette(np.zeros((2, 2, 4), dtype=np.int32), palette)
    with pytest.raises(TypeError):
        octobit.orphan_pixels(np.zeros((2, 2), dtype=np.uint8))


# Masks, checked against the golden file of octobit-core.


def test_masks_match_the_golden_image():
    expected = load("core/masks.png")
    strip = np.full((32, 3 * 33 + 3 * 49 - 1), 2, dtype=np.uint8)
    left = 0
    for width, height in [(32, 32), (48, 27)]:
        for shape in ["square", "circle", "triangle"]:
            mask = octobit.mask(width, height, shape)
            assert mask.dtype == np.uint8
            assert mask.shape == (height, width)
            strip[:height, left : left + width] = mask
            left += width + 1

    assert (strip == expected.pixels()).all()


def test_masks():
    assert (octobit.mask(3, 2, "full") == 1).all()
    assert octobit.mask(5, 5, "circle").sum() == 21
    assert octobit.mask(4, 2, "square").tolist() == [[0, 1, 1, 0], [0, 1, 1, 0]]
    image = np.zeros((2, 3, 4), dtype=np.uint8)
    image[..., 3] = [[0, 127, 128], [255, 1, 200]]
    assert octobit.mask_from_alpha(image).tolist() == [[0, 0, 1], [1, 0, 1]]


@pytest.mark.parametrize(
    "width, height, shape", [(0, 4, "full"), (4, -1, "full"), (4, 4, "hexagon")]
)
def test_invalid_masks(width, height, shape):
    with pytest.raises(OctoError):
        octobit.mask(width, height, shape)


def test_mask_from_alpha_rejects_bad_input():
    with pytest.raises(OctoError):
        octobit.mask_from_alpha(np.zeros((2, 2), dtype=np.uint8))
    with pytest.raises(TypeError):
        octobit.mask_from_alpha(np.zeros((2, 2, 4), dtype=np.float32))


# Templates, checked against the golden file of octobit-core.


def test_template_progress_matches_the_golden_image():
    clear, highlight = 4, 5
    image = np.full((12, 16), 1, dtype=np.uint8)
    fill(image, 1, 1, 15, 11, 2)
    fill(image, 4, 4, 12, 8, 3)
    for x, y in [(0, 0), (15, 0), (0, 11), (15, 11)]:
        image[y, x] = clear
    pixels = np.zeros((24, 32), dtype=np.uint8)
    fill(pixels, 10, 8, 26, 14, 1)
    fill(pixels, 11, 9, 25, 14, 2)
    fill(pixels, 14, 12, 22, 14, 3)
    fill(pixels, 2, 2, 6, 5, 3)
    pixels[10, 12] = 0
    expected = load("core/template-progress.png")
    canvas = Canvas.from_array(pixels, expected.palette)

    template = octobit.Template(image, 10, 8, skip=clear)
    matched, total, remaining = template.progress(canvas)

    assert total == 16 * 12 - 4
    assert matched + len(remaining) == total
    shown = canvas.copy()
    shown.apply(np.column_stack([remaining[:, :2], np.full(len(remaining), highlight)]))
    assert shown == expected
    # Applying the remaining pixels completes the template.
    canvas.apply(remaining)
    assert template.progress(canvas)[:2] == (total, total)


def test_template_damage_and_repair(palette):
    canvas = Canvas(6, 4, palette)
    template = octobit.Template(Canvas(3, 2, palette, fill=1), 2, 1)
    canvas.apply(template.progress(canvas)[2])
    before = canvas.copy()
    canvas.apply([(2, 1, 2), (3, 2, 0), (0, 0, 2)])

    damage = template.damage(before, canvas)

    assert damage.dtype == np.uint32
    assert damage.tolist() == [[2, 1, 1], [3, 2, 1]]
    canvas.apply(damage)
    assert canvas.diff(before).tolist() == [[0, 0, 0]]
    with pytest.raises(OctoError):
        template.damage(before, Canvas(2, 2, palette))


def test_template_clips_and_skips(palette):
    template = octobit.Template([[1, 0], [0, 1]], 3, 3, skip=0)
    matched, total, remaining = template.progress(Canvas(4, 4, palette))

    assert (matched, total) == (0, 1)
    assert remaining.tolist() == [[3, 3, 1]]
    assert (template.x, template.y, template.skip) == (3, 3, 0)
    assert repr(template) == "Template(width=2, height=2, x=3, y=3, skip=0)"
    far = octobit.Template(np.ones((2, 2), dtype=np.int64), 10, 10)
    assert far.progress(Canvas(4, 4, palette))[:2] == (0, 0)
    assert far.progress(Canvas(4, 4, palette))[2].shape == (0, 3)
    assert far.skip is None


@pytest.mark.parametrize(
    "image, x, y, skip",
    [
        ([[0, 256]], 0, 0, None),
        ([[0, -1]], 0, 0, None),
        ([0, 1], 0, 0, None),
        ([[0, 1]], -1, 0, None),
        ([[0, 1]], 0, 2**32, None),
        ([[0, 1]], 0, 0, 256),
    ],
)
def test_invalid_templates(image, x, y, skip):
    with pytest.raises(OctoError):
        octobit.Template(image, x, y, skip)


@pytest.mark.parametrize("value", [256, -1, 2**40])
def test_template_values_outside_bytes_are_invalid_arguments(value):
    # A template image has no palette, so a value outside 0 to 255 is not out of a palette.
    with pytest.raises(OctoError) as excinfo:
        octobit.Template(np.array([[0, value]], dtype=np.int64), 0, 0)
    assert excinfo.value.code == "invalid-argument"


def test_template_rejects_float_images():
    with pytest.raises(TypeError):
        octobit.Template(np.zeros((2, 2)), 0, 0)


def test_diff_rect(palette):
    old = Canvas(6, 4, palette)
    new = old.copy()
    new.apply([(0, 0, 1), (2, 1, 2), (4, 2, 1), (5, 3, 2)])

    changes = old.diff_rect(new, 1, 1, 4, 2)

    assert changes.dtype == np.uint32
    assert changes.tolist() == [[2, 1, 2], [4, 2, 1]]
    assert old.diff_rect(new, 1, 1, 0, 2).shape == (0, 3)
    assert old.diff_rect(new, 0, 0, 6, 4).tolist() == old.diff(new).tolist()
    with pytest.raises(OctoError):
        old.diff_rect(new, 3, 0, 4, 1)
    with pytest.raises(OctoError):
        old.diff_rect(new, -1, 0, 1, 1)
    with pytest.raises(OctoError):
        old.diff_rect(Canvas(2, 2, palette), 0, 0, 1, 1)


# Palette files


def test_palette_files_round_trip():
    palette = Palette([(0, 0, 0), (29, 43, 83), (255, 241, 232)])

    hex_text = palette.to_hex()
    gpl = palette.to_gpl("Test")
    pal = palette.to_pal()

    assert hex_text == "000000\n1d2b53\nfff1e8\n"
    assert gpl.startswith("GIMP Palette\nName: Test\n")
    assert pal.startswith("JASC-PAL\r\n0100\r\n3\r\n")
    for text in (hex_text, gpl, pal):
        assert Palette.read(text) == palette
    assert Palette.read_hex(hex_text) == palette
    assert Palette.read_gpl(gpl) == palette
    assert Palette.read_pal(pal) == palette
    assert Palette.read("#1D2B53\n") == Palette([(29, 43, 83)])


def test_palette_files_with_alpha():
    palette = Palette([(0, 0, 0, 0), (255, 0, 77)])

    assert palette.to_hex() == "00000000\nff004d\n"
    assert Palette.read(palette.to_gpl("Alpha")) == palette
    with pytest.raises(OctoError):
        palette.to_pal()


@pytest.mark.parametrize(
    "read, text",
    [
        (Palette.read, ""),
        (Palette.read, "nope\n"),
        (Palette.read_hex, "12345\n"),
        (Palette.read_gpl, "000000\n"),
        (Palette.read_pal, "JASC-PAL\n0100\n2\n0 0 0\n"),
        (Palette.read_hex, "000000\n" * 257),
    ],
)
def test_invalid_palette_files(read, text):
    with pytest.raises(OctoError):
        read(text)


def test_palette_files_are_text():
    with pytest.raises(TypeError):
        Palette.read(b"000000\n")


# Upscaling, checked against the golden files of octobit-pixel.


def test_upscaling_matches_the_golden_images():
    sprite = load("pixel/sprite.png")

    x4 = sprite.upscale(4)
    smooth = sprite.scale2x()

    assert x4 == load("pixel/sprite-x4.png")
    assert smooth == load("pixel/sprite-scale2x.png")
    assert smooth.scale2x() == load("pixel/sprite-scale2x-twice.png")
    assert (x4.width, x4.height) == (64, 64)
    assert x4.palette == sprite.palette


def test_upscale(palette):
    canvas = Canvas.from_array([[0, 1]], palette)

    assert canvas.upscale(2).pixels().tolist() == [[0, 0, 1, 1], [0, 0, 1, 1]]
    assert canvas.upscale(1) == canvas
    assert canvas.scale2x().pixels().tolist() == [[0, 0, 1, 1], [0, 0, 1, 1]]
    with pytest.raises(OctoError):
        canvas.upscale(0)
    with pytest.raises(OctoError):
        canvas.upscale(-2)
    with pytest.raises(OctoError):
        canvas.upscale(2**31)


# Palette generation and outlines, checked against the golden files of octobit-pixel.


@pytest.mark.parametrize("colors", [8, 16])
def test_generated_palettes_match_the_golden_images(colors):
    photo = octobit.decode_png((GOLDEN / "pixel" / "sweep.png").read_bytes())
    expected = load(f"pixel/sweep-palette-{colors}.png")

    palette = octobit.generate_palette(photo, colors)

    assert palette == expected.palette
    holder = Canvas(1, 1, palette)
    assert holder.template(photo, photo.shape[1], photo.shape[0]) == expected


def test_generate_palette():
    image = np.array([[RED, RED], [WHITE, (9, 9, 9, 0)]], dtype=np.uint8)

    assert octobit.generate_palette(image, 8) == Palette([(0, 0, 0, 0), RED, WHITE])
    assert len(octobit.generate_palette(image, 1)) == 1
    for colors in (0, 257, -1, 2**70):
        with pytest.raises(OctoError):
            octobit.generate_palette(image, colors)
    with pytest.raises(OctoError):
        octobit.generate_palette(np.zeros((2, 2, 3), dtype=np.uint8), 4)
    with pytest.raises(OctoError):
        octobit.generate_palette(np.zeros((0, 2, 4), dtype=np.uint8), 4)
    with pytest.raises(TypeError):
        octobit.generate_palette(image.astype(np.int32), 4)
    with pytest.raises(TypeError):
        octobit.generate_palette(image, 4.5)


@pytest.mark.parametrize("side", ["outside", "inside"])
@pytest.mark.parametrize("connectivity", ["four", "eight"])
def test_outlines_match_the_golden_images(side, connectivity):
    neighbours = 4 if connectivity == "four" else 8
    expected = load(f"pixel/sprite-outline-{side}-{neighbours}.png")
    # The sprite palette plus the outline color at index 4.
    sprite = Canvas.from_array(load("pixel/sprite.png").pixels(), expected.palette)

    assert sprite.outline(4, 0, side, connectivity) == expected


def test_outline(palette):
    canvas = Canvas.from_array([[0, 0, 0], [0, 1, 0], [0, 0, 0]], palette)

    outlined = canvas.outline(2, 0)
    assert outlined.pixels().tolist() == [[0, 2, 0], [2, 1, 2], [0, 2, 0]]
    assert outlined.palette == canvas.palette
    inside = canvas.outline(2, 0, side="inside")
    assert inside.pixels().tolist() == [[0, 0, 0], [0, 2, 0], [0, 0, 0]]
    assert canvas.outline(2, 0, connectivity="eight").pixels().tolist() == [
        [2, 2, 2],
        [2, 1, 2],
        [2, 2, 2],
    ]
    for index, transparent in [(3, 0), (2, 3), (-1, 0), (2, 256)]:
        with pytest.raises(OctoError, match="outside the palette"):
            canvas.outline(index, transparent)
    with pytest.raises(OctoError, match="side"):
        canvas.outline(2, 0, "around")
    with pytest.raises(OctoError, match="connectivity"):
        canvas.outline(2, 0, "outside", "six")


def test_set_palette(palette):
    canvas = Canvas.from_array([[0, 1, 2]], palette)
    two = Palette([BLACK, RED])

    # A table that moves 2 to 1 and 1 to 0.
    canvas.set_palette(two, np.array([0, 0, 1], dtype=np.uint8))
    assert canvas.pixels().tolist() == [[0, 0, 1]]
    assert canvas.palette == two
    # Without a table the indices stay.
    canvas.set_palette(Palette([WHITE, BLACK]))
    assert canvas.pixels().tolist() == [[0, 0, 1]]
    assert canvas.palette == Palette([WHITE, BLACK])
    # The table only has to cover the indices in use, and accepts any integer type.
    canvas.set_palette(two, [1, 0])
    assert canvas.pixels().tolist() == [[1, 1, 0]]


@pytest.mark.parametrize(
    "remap, match",
    [
        ([0, 9, 1], "outside the palette"),
        ([0, 0], "uses index 2"),
        ([0, 1, 256], "outside the range 0 to 255"),
        ([0, 1, -1], "outside the range 0 to 255"),
        (np.array([0, 1, 2**63], dtype=np.uint64), "holds 9223372036854775808, outside the range"),
        ([[0, 1, 1]], "shape"),
        (None, "outside the palette"),
    ],
)
def test_set_palette_is_all_or_nothing(palette, remap, match):
    canvas = Canvas.from_array([[0, 1, 2]], palette)
    with pytest.raises(OctoError, match=match):
        canvas.set_palette(Palette([BLACK, RED]), remap)
    assert canvas.pixels().tolist() == [[0, 1, 2]]
    assert canvas.palette == palette


def test_set_palette_rejects_floats(palette):
    canvas = Canvas.from_array([[0, 1, 2]], palette)
    with pytest.raises(TypeError):
        canvas.set_palette(palette, [0.5, 1, 2])
    assert canvas.palette == palette


# Lint fixes, checked against the golden files of octobit-lint.

# The palette of the outline sprite in crates/octobit-lint/tests/golden.rs, and the colors it
# uses that are not in the palette.
OUTLINE_PALETTE = [(0, 0, 0, 0)] + [
    hex_color(c) for c in (0x1D2B53, 0x29ADFF, 0xFFF1E8, 0x00E436, 0x2AADFF)
]
OUTLINE_EXTRAS = [(0x1D, 0x2B, 0x53, 200), hex_color(0x7E2553), (0x29, 0xAD, 0xFF, 60)]


def indexed(image, colors):
    """Returns the palette index of every pixel of an RGBA image, found with NumPy."""
    colors = np.array(colors, dtype=np.uint8)
    matches = (image[:, :, None, :] == colors[None, None, :, :]).all(axis=3)
    assert (matches.sum(axis=2) == 1).all()
    return matches.argmax(axis=2)


def set_rgba(image, rows):
    image[rows[:, 1], rows[:, 0]] = rows[:, 2:]


def test_lint_fixes_match_the_golden_image():
    # As crates/octobit-lint/tests/golden.rs fixes it: palette first, then the indexed rules,
    # then the RGBA rules.
    image = octobit.decode_png((GOLDEN / "lint" / "outline.png").read_bytes())
    palette = Palette(OUTLINE_PALETTE)
    extended = OUTLINE_PALETTE + OUTLINE_EXTRAS
    canvas = Canvas.from_array(indexed(image, extended), Palette(extended))

    assert octobit.orphan_pixels(canvas).tolist() == [[12, 9], [0, 15]]
    assert octobit.double_pixels(canvas).tolist() == [[4, 2], [15, 13]]
    assert octobit.off_palette(image, palette).tolist() == [
        [10, 11], [11, 11], [9, 14], [10, 14], [0, 15]
    ]
    assert octobit.semi_transparent_pixels(image).tolist() == [[9, 14], [10, 14], [0, 15]]
    # Index 4 of the palette is unused; the extras after it are used.
    assert octobit.unused_colors(canvas).tolist() == [4]
    near = octobit.near_duplicate_colors(palette)
    assert near.dtype == np.uint32
    assert near.tolist() == [[2, 5]]

    merged, remap = octobit.fix_near_duplicate_colors(palette, near)
    assert remap.dtype == np.uint8 and remap.shape == (256,)
    assert remap[:9].tolist() == [0, 1, 2, 3, 4, 2, 5, 6, 7]
    pixels = remap[canvas.pixels()]
    with_extras = Palette(merged.colors().tolist() + OUTLINE_EXTRAS)
    unused = octobit.unused_colors(Canvas.from_array(pixels, with_extras))
    palette, remap = octobit.fix_unused_colors(merged, unused)
    pixels = remap[pixels]
    kept = [(0, 0, 0, 0)] + [hex_color(c) for c in (0x1D2B53, 0x29ADFF, 0xFFF1E8)]
    assert palette == Palette(kept)

    full = Palette(palette.colors().tolist() + OUTLINE_EXTRAS)
    canvas = Canvas.from_array(pixels, full)
    canvas.apply(octobit.fix_orphan_pixels(canvas, octobit.orphan_pixels(canvas)))
    canvas.apply(octobit.fix_double_pixels(canvas, octobit.double_pixels(canvas)))

    output = full.colors()[canvas.pixels()]
    semi = octobit.semi_transparent_pixels(output)
    set_rgba(output, octobit.fix_semi_transparent_pixels(output, semi))
    changes = octobit.fix_off_palette(output, palette, octobit.off_palette(output, palette))
    assert changes.dtype == np.uint32 and changes.shape[1] == 6
    set_rgba(output, changes)
    expected = octobit.decode_png((GOLDEN / "lint" / "outline-fixed.png").read_bytes())
    assert (output == expected).all()

    assert octobit.orphan_pixels(canvas).shape == (0, 2)
    assert octobit.double_pixels(canvas).shape == (0, 2)
    assert octobit.off_palette(output, palette).shape == (0, 2)
    assert octobit.semi_transparent_pixels(output).shape == (0, 2)
    assert octobit.near_duplicate_colors(palette).shape == (0, 2)


def test_lint_fixes(palette):
    canvas = Canvas(4, 3, palette)
    canvas.apply([(1, 1, 1), (3, 2, 1)])
    image = np.array([[RED, (9, 9, 9, 100)]], dtype=np.uint8)

    # Findings that the rule does not report are skipped.
    assert octobit.fix_orphan_pixels(canvas, [(0, 0), (3, 2)]).tolist() == [[3, 2, 0]]
    assert octobit.fix_orphan_pixels(canvas, []).shape == (0, 3)
    int8 = np.array([[3, 2]], dtype=np.int8)
    assert octobit.fix_double_pixels(canvas, int8).shape == (0, 3)
    assert octobit.fix_semi_transparent_pixels(image, [(0, 0), (1, 0)]).tolist() == [
        [1, 0, 9, 9, 9, 0]
    ]
    on_palette = Palette([RED, (9, 9, 9, 100)])
    assert octobit.fix_off_palette(image, on_palette, [(0, 0)]).shape == (0, 6)
    black = Palette([BLACK])
    assert octobit.fix_off_palette(image, black, [(1, 0)]).tolist() == [[1, 0, 0, 0, 0, 255]]
    assert octobit.unused_colors(canvas).dtype == np.uint32
    assert octobit.unused_colors(canvas).tolist() == [2]

    # A pair merges into its lower index in either order.
    merged, remap = octobit.fix_near_duplicate_colors(palette, [(2, 0)])
    same, same_remap = octobit.fix_near_duplicate_colors(palette, [(0, 2)])
    assert merged == same and (remap == same_remap).all()
    assert merged == Palette([BLACK, WHITE])
    assert remap[:3].tolist() == [0, 1, 0]
    reduced, remap = octobit.fix_unused_colors(palette, [0, 1, 2])
    assert reduced == Palette([BLACK])
    assert remap[:3].tolist() == [0, 0, 0]
    reduced, remap = octobit.fix_unused_colors(palette, np.array([], dtype=np.float64))
    assert reduced == palette


@pytest.mark.parametrize(
    "call, error",
    [
        (lambda c, i, p: octobit.fix_orphan_pixels(c, [(4, 0)]), OctoError),
        (lambda c, i, p: octobit.fix_double_pixels(c, [(0, -1)]), OctoError),
        (lambda c, i, p: octobit.fix_orphan_pixels(c, [(0, 0, 1)]), OctoError),
        (lambda c, i, p: octobit.fix_orphan_pixels(c, [0, 0]), OctoError),
        (lambda c, i, p: octobit.fix_orphan_pixels(c, np.array([[0.0, 0.0]])), TypeError),
        (lambda c, i, p: octobit.fix_orphan_pixels(i, [(0, 0)]), TypeError),
        (lambda c, i, p: octobit.fix_semi_transparent_pixels(i, [(2, 0)]), OctoError),
        (lambda c, i, p: octobit.fix_semi_transparent_pixels(i.astype(np.int16), []), TypeError),
        (lambda c, i, p: octobit.fix_off_palette(i, p, [(0, 1)]), OctoError),
        (lambda c, i, p: octobit.fix_off_palette(i[:, :, :3], p, []), OctoError),
        (lambda c, i, p: octobit.semi_transparent_pixels(i[:, :, :3]), OctoError),
        (lambda c, i, p: octobit.semi_transparent_pixels(i.astype(np.float32)), TypeError),
        (lambda c, i, p: octobit.fix_unused_colors(p, [3]), OctoError),
        (lambda c, i, p: octobit.fix_unused_colors(p, [-1]), OctoError),
        (lambda c, i, p: octobit.fix_unused_colors(p, [[0]]), OctoError),
        (lambda c, i, p: octobit.fix_unused_colors(p, [0.5]), TypeError),
        (lambda c, i, p: octobit.fix_near_duplicate_colors(p, [(0, 3)]), OctoError),
        (lambda c, i, p: octobit.fix_near_duplicate_colors(p, [0, 1]), OctoError),
        (lambda c, i, p: octobit.near_duplicate_colors(p, float("nan")), OctoError),
        (lambda c, i, p: octobit.near_duplicate_colors(p, -0.1), OctoError),
        (lambda c, i, p: octobit.near_duplicate_colors(p, "0.1"), TypeError),
        (lambda c, i, p: octobit.unused_colors(p), TypeError),
    ],
)
def test_lint_rejects_bad_findings(palette, call, error):
    canvas = Canvas(4, 3, palette)
    image = np.array([[RED, (9, 9, 9, 100)]], dtype=np.uint8)
    with pytest.raises(error):
        call(canvas, image, palette)


def test_near_duplicate_threshold():
    palette = Palette([BLACK, RED, (231, 40, 40), (0, 0, 0, 0), (9, 9, 9, 0)])

    assert octobit.NEAR_DUPLICATE_DISTANCE == 0.02
    assert octobit.near_duplicate_colors(palette).tolist() == [[1, 2], [3, 4]]
    assert octobit.near_duplicate_colors(palette, 0.02).tolist() == [[1, 2], [3, 4]]
    assert octobit.near_duplicate_colors(palette, 0).shape == (0, 2)
    every_pair = [[0, 1], [0, 2], [1, 2], [3, 4]]
    assert octobit.near_duplicate_colors(palette, 1).tolist() == every_pair
    assert octobit.near_duplicate_colors(palette, float("inf")).tolist() == every_pair
    assert octobit.near_duplicate_colors(palette, 1e300).shape == (4, 2)
    # A threshold too small for f32 still finds exact duplicates and transparent pairs.
    twins = Palette([BLACK, BLACK, RED])
    for tiny in [1e-50, 5e-324, 7e-46]:
        assert octobit.near_duplicate_colors(twins, tiny).tolist() == [[0, 1]]
    assert octobit.near_duplicate_colors(twins, 0.0).shape == (0, 2)


def test_rule_ids():
    assert [
        octobit.ORPHAN_PIXEL,
        octobit.OFF_PALETTE,
        octobit.DOUBLE_PIXEL,
        octobit.UNUSED_COLOR,
        octobit.NEAR_DUPLICATE_COLOR,
        octobit.SEMI_TRANSPARENT_PIXEL,
    ] == [
        "orphan-pixel",
        "off-palette",
        "double-pixel",
        "unused-color",
        "near-duplicate-color",
        "semi-transparent-pixel",
    ]


# Lines, checked against the golden file of octobit-core.


def test_lines_match_the_golden_image():
    size, last = 33, 32
    border = (
        [(x, 0) for x in range(last)]
        + [(last, y) for y in range(last)]
        + [(last - x, last) for x in range(last)]
        + [(0, last - y) for y in range(last)]
    )
    pixels = np.zeros((size, size), dtype=np.uint8)
    for n, (x, y) in enumerate(border[::4]):
        points = octobit.line(16, 16, x, y)
        pixels[points[:, 1], points[:, 0]] = 1 + n % 3

    assert (pixels == load("core/lines.png").pixels()).all()


def test_line():
    points = octobit.line(0, 0, 4, 2)

    assert points.dtype == np.int32
    assert points.tolist() == [[0, 0], [1, 0], [2, 1], [3, 1], [4, 2]]
    assert octobit.line(4, 2, 0, 0).tolist() == points[::-1].tolist()
    assert octobit.line(3, 3, 3, 3).tolist() == [[3, 3]]
    assert octobit.line(-2, 1, 1, -1).tolist() == [[-2, 1], [-1, 0], [0, 0], [1, -1]]
    with pytest.raises(OctoError):
        octobit.line(-(2**31) - 1, 0, 2, 2)
    with pytest.raises(OctoError):
        octobit.line(0, 0, 2**31, 2)
    with pytest.raises(OctoError):
        octobit.line(-(2**31), 0, 2**31 - 1, 0)
    assert len(octobit.line(-(2**25), 0, 2**25 - 1, 0)) == 2**26


def test_replay_keeps_its_own_copy_of_the_changes():
    canvas = octobit.Canvas(2, 1, octobit.Palette([(0, 0, 0), (255, 255, 255)]))
    changes = np.array([[0, 0, 1], [1, 0, 1]], dtype=np.int64)
    steps = octobit.replay(canvas, changes, 1)
    changes[:, 2] = 0
    assert [pixels.tolist() for _, pixels in steps] == [[[1, 0]], [[1, 1]]]


# Limits and unusual arrays

MIB = 1024 * 1024


def broadcast(width, height, channels=None):
    """An array of the given size that takes no memory of its own."""
    shape = (height, width) if channels is None else (height, width, channels)
    return np.broadcast_to(np.uint8(1), shape)


@pytest.mark.parametrize("width, height", [(8193, 8192), (64 * MIB + 1, 1), (10**6, 10**6)])
def test_images_above_64_mi_pixels_raise(palette, width, height):
    dot = Canvas(1, 1, palette)
    side = Canvas(1, 4096, palette)
    document = octobit.Document(4, 4)
    ink = document.add_layer("ink")
    paint = document.add_layer("paint", "rgba")
    for call in [
        lambda: Canvas(width, height, palette),
        lambda: Canvas(height, width, palette, fill=1),
        lambda: Canvas.from_array(broadcast(width, height), palette),
        lambda: dot.upscale(8193),
        lambda: dot.upscale(10**6),
        lambda: side.upscale(2**20),
        lambda: dot.upscale(2**32 - 1),
        lambda: dot.template(broadcast(width, height, 4), width, height),
        lambda: octobit.mask(width, height, "full"),
        lambda: octobit.mask(width, height, "circle"),
        lambda: octobit.mask_from_alpha(broadcast(width, height, 4)),
        lambda: octobit.Template(broadcast(width, height), 0, 0),
        lambda: document.write_indexed(ink, 0, 0, 0, broadcast(width, height)),
        lambda: document.write_rgba(paint, 0, 0, 0, broadcast(width, height, 4)),
    ]:
        with pytest.raises(OctoError, match="64 Mi pixels") as excinfo:
            call()
        assert excinfo.value.code == "out-of-memory"


def test_results_above_64_mi_pixels_raise(palette):
    canvas = Canvas(8192, 4096, palette)
    for call in [canvas.scale2x, lambda: canvas.upscale(2)]:
        with pytest.raises(OctoError, match="16384x8192.*64 Mi pixels") as excinfo:
            call()
        assert excinfo.value.code == "out-of-memory"


def test_images_of_64_mi_pixels_work(palette):
    canvas = Canvas(8192, 8192, palette)
    assert canvas.copy() == canvas
    assert octobit.mask(8192, 8192, "full").shape == (8192, 8192)
    with pytest.raises(OctoError, match="at least 1"):
        Canvas(0, 10**6, palette)


def misaligned(array):
    """A copy of array whose data starts at an odd address."""
    raw = np.frombuffer(b"x" + array.tobytes(), dtype=array.dtype, offset=1)
    raw = raw.reshape(array.shape)
    assert not raw.flags.aligned
    return raw


def test_misaligned_arrays(palette):
    canvas = Canvas(4, 4, palette)
    rows = misaligned(np.array([[1, 1, 2]], dtype=np.int64))
    assert canvas.apply(rows) == (1, 1, 1, 1)
    assert canvas.get(1, 1) == 2
    indices = misaligned(np.array([[0, 1], [2, 1]], dtype=np.int64))
    assert Canvas.from_array(indices, palette).pixels().tolist() == [[0, 1], [2, 1]]
    assert [n for n, _ in octobit.replay(canvas, rows, every=1)] == [1]
    big_endian = np.array([[1, 2, 1]], dtype=">i8")
    assert canvas.apply(big_endian) == (1, 2, 1, 1)


@pytest.mark.parametrize("value", [2**63, 2**64, -(2**63) - 1, 2**200])
def test_lists_with_integers_outside_int64(palette, value):
    canvas = Canvas(4, 4, palette)
    for call in [
        lambda: canvas.apply([(value, 0, 1)]),
        lambda: canvas.apply([(0, 0, 1), (value, -1, 1)]),
        lambda: canvas.apply(np.array([(0, 0, value)], dtype=object)),
        lambda: Canvas.from_array([[value]], palette),
        lambda: Canvas.from_array([[1, value]], palette),
        lambda: canvas.set_palette(palette, [0, value, 1]),
        lambda: octobit.fix_orphan_pixels(canvas, [(0, value)]),
        lambda: octobit.Template([[value]], 0, 0),
    ]:
        with pytest.raises(OctoError, match=rf"{value}, outside the range -2\^63") as excinfo:
            call()
        assert excinfo.value.code == "invalid-argument"
    assert canvas == Canvas(4, 4, palette)


def test_uint64_values_are_reported_as_given(palette):
    rows = np.array([[0, 0, 2**63 + 1]], dtype=np.uint64)
    with pytest.raises(OctoError, match="9223372036854775809, outside the range"):
        Canvas(4, 4, palette).apply(rows)
    small = np.array([[0, 0, 1]], dtype=np.uint64)
    assert Canvas(4, 4, palette).apply(small) == (0, 0, 1, 1)


@pytest.mark.parametrize(
    "value", [[[0, 0, 2**64], [0, 0.5, 1]], [["a", 0, 2**64]], [[None, 0, 2**64]], [[True, False, True]]]
)
def test_lists_with_other_types_still_raise_type_error(palette, value):
    with pytest.raises(TypeError):
        Canvas(4, 4, palette).apply(value)


@pytest.mark.parametrize("index", [256, -1, 3])
def test_remap_outside_the_palette_has_the_npm_code(palette, index):
    canvas = Canvas(1, 1, palette)
    with pytest.raises(OctoError) as excinfo:
        canvas.set_palette(palette, [index])
    assert excinfo.value.code == "index-out-of-palette"
