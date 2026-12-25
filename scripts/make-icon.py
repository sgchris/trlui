#!/usr/bin/env python3
"""Draw the app icon (a winking owl) into assets/icons/ (dev tool, needs Pillow).

Large sizes show the owl on a branch; small sizes show just a bolder head.
"""

from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

SIZE = 1024
SCALE = 4  # supersampling for smooth edges
ACCENT, ACCENT_DARK = "#4F46E5", "#3730A3"
INK, AMBER, WHITE = "#1B1A24", "#D97706", "#FFFFFF"
TILE, TILE_BORDER = "#F5F5F9", "#E3E3EC"
SMALL_MAX = 48  # sizes up to this use the head-only drawing
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
ICNS_SIZES = [32, 64, 128, 256, 512, 1024]


class Pen:
    def __init__(self) -> None:
        self.image = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (0, 0, 0, 0))
        self.draw = ImageDraw.Draw(self.image)

    def rect(self, box, radius, fill, **kwargs) -> None:
        self.draw.rounded_rectangle([v * SCALE for v in box], radius=radius * SCALE, fill=fill, **kwargs)

    def circle(self, x, y, r, fill) -> None:
        self.draw.ellipse([(x - r) * SCALE, (y - r) * SCALE, (x + r) * SCALE, (y + r) * SCALE], fill=fill)

    def line(self, points, color, width) -> None:
        """A thick polyline with round caps and joints."""
        xy = [(x * SCALE, y * SCALE) for x, y in points]
        self.draw.line(xy, fill=color, width=width * SCALE, joint="curve")
        for x, y in points:
            self.circle(x, y, width / 2, color)

    def shape(self, points, color, width) -> None:
        """A filled polygon with rounded corners."""
        self.draw.polygon([(x * SCALE, y * SCALE) for x, y in points], fill=color)
        self.line([*points, points[0]], color, width)


def bezier(p0, p1, p2, p3, steps=40):
    for i in range(steps + 1):
        t = i / steps
        u = 1 - t
        yield tuple(
            u**3 * a + 3 * u * u * t * b + 3 * u * t * t * c + t**3 * d for a, b, c, d in zip(p0, p1, p2, p3)
        )


def draw_full() -> Image.Image:
    tile = Pen()
    tile.rect((100, 100, 924, 924), 185, TILE, outline=TILE_BORDER, width=8 * SCALE)

    art = Pen()
    art.line([(80, 772), (944, 772)], INK, 52)
    art.line(list(bezier((640, 772), (700, 772), (710, 854), (790, 854))), INK, 40)
    art.circle(800, 854, 36, AMBER)
    art.line([(420, 700), (420, 760)], ACCENT_DARK, 40)
    art.line([(604, 700), (604, 760)], ACCENT_DARK, 40)
    art.shape([(338, 300), (318, 170), (440, 262)], ACCENT, 44)
    art.shape([(686, 300), (706, 170), (584, 262)], ACCENT, 44)
    art.rect((252, 242, 772, 722), 200, ACCENT)
    art.rect((322, 338, 702, 574), 110, WHITE)
    art.line([(394, 410), (446, 456), (394, 502)], INK, 36)
    art.line([(568, 470), (640, 470)], INK, 36)
    art.shape([(482, 530), (542, 530), (512, 558)], AMBER, 26)

    inside = Pen()
    inside.rect((100, 100, 924, 924), 185, WHITE)
    art.image.putalpha(ImageChops.multiply(art.image.getchannel("A"), inside.image.getchannel("A")))
    tile.image.alpha_composite(art.image)
    return tile.image


def draw_small() -> Image.Image:
    pen = Pen()
    pen.shape([(130, 420), (90, 70), (420, 230)], ACCENT, 80)
    pen.shape([(894, 420), (934, 70), (604, 230)], ACCENT, 80)
    pen.rect((50, 170, 974, 990), 340, ACCENT)
    pen.rect((140, 330, 884, 770), 200, WHITE)
    pen.line([(270, 440), (390, 545), (270, 650)], INK, 92)
    pen.line([(600, 560), (750, 560)], INK, 92)
    pen.shape([(450, 800), (574, 800), (512, 870)], AMBER, 60)
    return pen.image


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "assets" / "icons"
    out.mkdir(parents=True, exist_ok=True)
    full, small = draw_full(), draw_small()

    def at(size: int) -> Image.Image:
        source = small if size <= SMALL_MAX else full
        return source.resize((size, size), Image.LANCZOS)

    at(SIZE).save(out / "Trlui.png")
    at(ICNS_SIZES[-1]).save(out / "Trlui.icns", append_images=[at(s) for s in ICNS_SIZES])
    at(ICO_SIZES[-1]).save(
        out / "Trlui.ico", sizes=[(s, s) for s in ICO_SIZES], append_images=[at(s) for s in ICO_SIZES]
    )


if __name__ == "__main__":
    main()
