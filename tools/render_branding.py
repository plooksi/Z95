"""Renders the Z95 logo rasters from the same geometry as the SVG files.

Source of truth:
  assets/branding/z95.svg       dark badge, white Z + red 95 (opaque UI, window icon)
  assets/branding/z95-text.svg  red letters only, no badge (Mica UI)
Keep the shapes below in step with those files. The letterforms are filled
block shapes in the style of the F95Zone wordmark (heavy grotesque, tight
spacing, white/red split on near-black) rather than the previous outlined
glyphs on a red gradient.

Outputs, written to assets/branding/:
  z95-256.png       badge preview
  z95-text-256.png  letters-only preview
  z95-64.rgba       raw RGBA of the badge, for the window icon (egui::IconData)
  z95.ico           multi-size badge icon embedded in the Windows executable

Run from the project root:  python3 tools/render_branding.py   (needs Pillow)
"""
import math
from PIL import Image, ImageDraw

BG = (24, 26, 29, 255)        # #181A1D, F95Zone's theme colour / dark ground
RED = (193, 39, 45, 255)      # #C1272D, the F95Zone logo red
WHITE = (255, 255, 255, 255)
SS = 4          # supersampling factor
OUT = "assets/branding/"

# Letterforms on the 256 design grid, matching z95.svg / z95-text.svg.
Z_PTS = [(16, 56), (88, 56), (88, 84), (46, 168), (92, 168), (92, 200),
         (16, 200), (16, 172), (58, 88), (16, 88)]
NINE_PTS = [(104, 56), (172, 56), (172, 200), (140, 200), (140, 138), (104, 138)]
NINE_COUNTER = (126, 82, 152, 110, 8)   # x0, y0, x1, y1, corner radius


def s(v):
    return v * SS


def scaled(pts):
    return [(s(x), s(y)) for x, y in pts]


def five_points():
    # Outline of the 5, with the bowl's lower-right corner approximated by
    # the same quadratic curve the SVG path uses (control (242, 200)).
    pts = [(184, 56), (242, 56), (242, 88), (216, 88), (216, 118),
           (242, 118), (242, 154)]
    x0, y0, cx, cy, x1, y1 = 242, 154, 242, 200, 198, 200
    for i in range(1, 9):
        t = i / 8
        pts.append(((1 - t) ** 2 * x0 + 2 * (1 - t) * t * cx + t * t * x1,
                    (1 - t) ** 2 * y0 + 2 * (1 - t) * t * cy + t * t * y1))
    pts += [(184, 200), (184, 168), (216, 168), (216, 126), (184, 126)]
    return pts


def rounded_rect_points(x0, y0, x1, y1, r, steps=6):
    pts = []
    for cx, cy, start in [(x1 - r, y0 + r, -90), (x1 - r, y1 - r, 0),
                          (x0 + r, y1 - r, 90), (x0 + r, y0 + r, 180)]:
        for i in range(steps + 1):
            a = math.radians(start + 90 * i / steps)
            pts.append((cx + r * math.cos(a), cy + r * math.sin(a)))
    return pts


def glyph_layer(big, pts, colour, counter=None):
    """One filled glyph on its own layer, with an optional punched counter."""
    layer = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    ImageDraw.Draw(layer).polygon(scaled(pts), fill=colour)
    if counter is not None:
        mask = Image.new("L", (big, big), 0)
        md = ImageDraw.Draw(mask)
        md.polygon(scaled(pts), fill=255)
        x0, y0, x1, y1, r = counter
        md.polygon(scaled(rounded_rect_points(x0, y0, x1, y1, r)), fill=0)
        layer.putalpha(mask)
    return layer


def letters(big, z_colour):
    canvas = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    canvas.alpha_composite(glyph_layer(big, Z_PTS, z_colour))
    canvas.alpha_composite(glyph_layer(big, NINE_PTS, RED, counter=NINE_COUNTER))
    canvas.alpha_composite(glyph_layer(big, five_points(), RED))
    return canvas


def render(size, badge):
    big = s(256)
    if badge:
        canvas = Image.new("RGBA", (big, big), (0, 0, 0, 0))
        ImageDraw.Draw(canvas).rounded_rectangle(
            [0, 0, big - 1, big - 1], radius=s(40), fill=BG)
        canvas.alpha_composite(letters(big, WHITE))
    else:
        canvas = letters(big, RED)
    return canvas.resize((size, size), Image.LANCZOS)


if __name__ == "__main__":
    badge = render(256, badge=True)
    badge.save(OUT + "z95-256.png")
    with open(OUT + "z95-64.rgba", "wb") as f:
        f.write(render(64, badge=True).tobytes())
    badge.save(OUT + "z95.ico", sizes=[(16, 16), (32, 32), (48, 48), (256, 256)])
    render(256, badge=False).save(OUT + "z95-text-256.png")
    print("rendered Z95 branding assets")
