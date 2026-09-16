"""Rasterise the Pulse mark to the PNG/ICO sizes Tauri bundles.

The SVG is the master. Rather than depend on a full SVG renderer, the path is
re-drawn here with the same geometry — it is six line segments — which keeps
the rasters pixel-snapped and the toolchain to one dependency (Pillow).

Run: python scripts/make-icons.py
"""

from PIL import Image, ImageDraw
import os

OUT = os.path.join(os.path.dirname(__file__), "..", "src-tauri", "icons")

# Vertices on the 32-unit grid, matching icon.svg exactly.
POINTS = [(2, 16), (8, 16), (11.5, 6), (16, 26), (19.5, 13), (22, 19), (30, 19)]
STROKE = 3.0
GRID = 32.0
# Render at 8x then downsample: antialiasing a thick polyline this way is
# cleaner than any per-size hinting, and the geometry is already pixel-aligned.
SUPERSAMPLE = 8


def render(size: int) -> Image.Image:
    big = size * SUPERSAMPLE
    scale = big / GRID
    image = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)
    pts = [(x * scale, y * scale) for x, y in POINTS]
    width = max(1, round(STROKE * scale))
    draw.line(pts, fill=(255, 255, 255, 255), width=width, joint="curve")
    # Round the caps; ImageDraw.line leaves them square.
    r = width / 2
    for x, y in (pts[0], pts[-1]):
        draw.ellipse([x - r, y - r, x + r, y + r], fill=(255, 255, 255, 255))
    return image.resize((size, size), Image.LANCZOS)


def main() -> None:
    os.makedirs(OUT, exist_ok=True)
    for size, name in [
        (32, "32x32.png"),
        (128, "128x128.png"),
        (256, "128x128@2x.png"),
        (512, "icon.png"),
    ]:
        path = os.path.join(OUT, name)
        render(size).save(path)
        print(f"wrote {name} ({size}x{size})")

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    frames = [render(s) for s in ico_sizes]
    ico = os.path.join(OUT, "icon.ico")
    frames[-1].save(ico, format="ICO", sizes=[(s, s) for s in ico_sizes])
    print(f"wrote icon.ico ({', '.join(str(s) for s in ico_sizes)})")


if __name__ == "__main__":
    main()
