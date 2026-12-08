"""Draw the emu launcher icon.

A rounded-square tile filled with a violet -> blue -> cyan diagonal gradient
(the launcher's accent colours) and a white, softly rounded play triangle.

Every size is rendered on its own at 8x supersampling and shrunk with LANCZOS,
so the small sizes stay crisp instead of being one big picture squeezed down.

Writes icon.png (256x256 RGBA, the window icon) and icon.ico (16 to 256, the
exe's icon resource) next to this script. Run it from anywhere:

    python apps/emu-launcher/assets/make_icon.py

Needs Pillow. The output is deterministic: running it again gives the same
bytes.
"""

import math
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent

SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
SUPER = 8  # supersampling factor

# The launcher's accent colours (src/style.rs): VIOLET, ACCENT, CYAN.
STOPS = (
    (0.0, (0x8B, 0x5C, 0xF6)),
    (0.5, (0x5B, 0x8C, 0xFF)),
    (1.0, (0x22, 0xD3, 0xEE)),
)

CORNER = 0.22  # tile corner radius, as a share of the tile width
MARGIN = 1 / 32  # transparent margin per side, as a share of the icon size
MARGIN_FREE_UP_TO = 24  # no margin at these sizes and below, so they stay full
MARK_HEIGHT = 0.46  # play triangle height, as a share of the tile
MARK_ROUNDING = 0.12  # play triangle corner radius, as a share of its height
MARK_SHIFT = 0.04  # shift to the right for optical centring, share of the tile


def colour_at(t):
    """Gradient colour at t in 0..1, interpolated between the stops."""
    for (t0, c0), (t1, c1) in zip(STOPS, STOPS[1:]):
        if t <= t1:
            k = (t - t0) / (t1 - t0)
            return tuple(round(a + (b - a) * k) for a, b in zip(c0, c1))
    return STOPS[-1][1]


def gradient(side):
    """A side x side RGBA image, gradient along the top-left to bottom-right diagonal."""
    steps = 2 * side - 1  # distinct values of x + y
    strip = Image.new("RGBA", (steps, 1))
    strip.putdata([colour_at(i / (steps - 1)) + (255,) for i in range(steps)])
    image = Image.new("RGBA", (side, side))
    for y in range(side):
        # Row y holds the strip values for x + y = y .. y + side - 1.
        image.paste(strip.crop((y, 0, y + side, 1)), (0, y))
    return image


def mark_mask(side):
    """Mask (side x side, L) of the rounded play triangle, 255 inside."""
    height = MARK_HEIGHT * side
    radius = MARK_ROUNDING * height
    # The rounded shape is the sharp triangle pulled in by `radius` and then
    # grown by `radius` again. That cuts each tip back, so start from a taller
    # sharp triangle to make the rounded one come out MARK_HEIGHT tall. For an
    # equilateral triangle that costs 2 * (sqrt(3) - 1) * radius.
    sharp = height + 2 * (math.sqrt(3) - 1) * radius
    width = sharp * math.sqrt(3) / 2
    corners = [(0.0, -sharp / 2), (0.0, sharp / 2), (width, 0.0)]
    centre = (width / 3, 0.0)  # centroid = incentre of an equilateral triangle
    inradius = sharp / (2 * math.sqrt(3))
    k = (inradius - radius) / inradius
    inset = [(centre[0] + k * (x - centre[0]), centre[1] + k * (y - centre[1])) for x, y in corners]

    # Centre the rounded outline's bounding box, then nudge it to the right.
    left = min(x for x, _ in inset) - radius
    right = max(x for x, _ in inset) + radius
    dx = side / 2 + MARK_SHIFT * side - (left + right) / 2
    dy = side / 2
    inset = [(x + dx, y + dy) for x, y in inset]
    centre = (centre[0] + dx, centre[1] + dy)

    mask = Image.new("L", (side, side), 0)
    draw = ImageDraw.Draw(mask)
    draw.polygon(inset, fill=255)
    for i, (px, py) in enumerate(inset):
        qx, qy = inset[(i + 1) % 3]
        draw.ellipse((px - radius, py - radius, px + radius, py + radius), fill=255)
        # The strip between this corner and the next, out to the true edge.
        ex, ey = qx - px, qy - py
        length = math.hypot(ex, ey)
        nx, ny = ey / length, -ex / length
        if (px - centre[0]) * nx + (py - centre[1]) * ny < 0:
            nx, ny = -nx, -ny  # point away from the middle
        draw.polygon(
            [(px, py), (qx, qy), (qx + nx * radius, qy + ny * radius), (px + nx * radius, py + ny * radius)],
            fill=255,
        )
    return mask


def render(size):
    """The icon at one size: size x size RGBA."""
    big = size * SUPER
    margin = 0 if size <= MARGIN_FREE_UP_TO else round(size * MARGIN * SUPER)
    side = big - 2 * margin

    tile_mask = Image.new("L", (side, side), 0)
    ImageDraw.Draw(tile_mask).rounded_rectangle(
        (0, 0, side - 1, side - 1), radius=CORNER * side, fill=255
    )
    tile = gradient(side)
    tile.putalpha(tile_mask)

    mark = Image.new("RGBA", (side, side), (255, 255, 255, 255))
    mark.putalpha(mark_mask(side))
    tile = Image.alpha_composite(tile, mark)

    canvas = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    canvas.paste(tile, (margin, margin))
    return canvas.resize((size, size), Image.Resampling.LANCZOS)


def main():
    frames = [render(size) for size in SIZES]
    largest = frames[-1]
    largest.save(HERE / "icon.png", format="PNG", compress_level=9)
    # Pillow takes the frames of the other sizes as they are (instead of
    # shrinking the largest) when they are passed with append_images.
    largest.save(
        HERE / "icon.ico",
        format="ICO",
        sizes=[(size, size) for size in SIZES],
        append_images=frames[:-1],
    )


if __name__ == "__main__":
    main()
