#!/usr/bin/env python3
"""Draw the app icon into assets/icons/ (dev tool, needs Pillow)."""

from pathlib import Path

from PIL import Image, ImageDraw

SIZE = 1024
SCALE = 4  # supersampling for smooth edges
ACCENT = "#4F46E5"
STROKE = 64


def draw() -> Image.Image:
    image = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (0, 0, 0, 0))
    pen = ImageDraw.Draw(image)

    def s(*values):
        return [v * SCALE for v in values]

    pen.rounded_rectangle(
        s(100, 100, 924, 924), radius=185 * SCALE, fill="#FFFFFF", outline="#E4E4E7", width=8 * SCALE
    )

    def line(*points):
        """A thick polyline with round caps and joints."""
        xy = [(x * SCALE, y * SCALE) for x, y in points]
        pen.line(xy, fill=ACCENT, width=STROKE * SCALE, joint="curve")
        r = STROKE * SCALE / 2
        for x, y in xy:
            pen.ellipse([x - r, y - r, x + r, y + r], fill=ACCENT)

    line((308, 368), (452, 512), (308, 656))  # >
    line((544, 656), (716, 656))  # _
    return image.resize((SIZE, SIZE), Image.LANCZOS)


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "assets" / "icons"
    out.mkdir(parents=True, exist_ok=True)
    icon = draw()
    icon.save(out / "Trlui.png")
    icon.save(out / "Trlui.icns")


if __name__ == "__main__":
    main()
