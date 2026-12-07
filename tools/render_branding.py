"""Renders the Z95 logo rasters from the same geometry as the SVG files.

Source of truth:
  assets/branding/z95.svg       red badge with white letters (opaque UI, window icon)
  assets/branding/z95-text.svg  red letters only, no badge (Mica UI)
Keep the shapes below in step with those files.

Outputs, written to assets/branding/:
  z95-256.png       badge preview
  z95-text-256.png  letters-only preview
  z95-64.rgba       raw RGBA of the badge, for the window icon (egui::IconData)
  z95.ico           multi-size badge icon embedded in the Windows executable

Run from the project root:  python3 tools/render_branding.py   (needs Pillow)
"""
import math
from PIL import Image, ImageDraw

RED = (173, 68, 68, 255)    # F95zone-style red, matches the SVG fill
WHITE = (255, 255, 255, 255)
SS = 4                      # supersampling factor
STROKE = 22                 # stroke width on the 256 design grid
OUT = "assets/branding/"


def s(v):
    return v * SS


def thick_polyline(draw, points, width, colour):
    # Round joins and caps: a line per segment, plus a disc at every vertex.
    r = width / 2
    for (x0, y0), (x1, y1) in zip(points, points[1:]):
        draw.line([(s(x0), s(y0)), (s(x1), s(y1))], fill=colour, width=int(width))
    for x, y in points:
        draw.ellipse([s(x) - r, s(y) - r, s(x) + r, s(y) + r], fill=colour)


def bezier(p0, p1, p2, p3, steps=40):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1 - t
        x = mt**3 * p0[0] + 3 * mt * mt * t * p1[0] + 3 * mt * t * t * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt * mt * t * p1[1] + 3 * mt * t * t * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    return pts


def ellipse_arc(cx, cy, rx, ry, start_deg, end_deg, steps=60):
    pts = []
    for i in range(steps + 1):
        a = math.radians(start_deg + (end_deg - start_deg) * i / steps)
        pts.append((cx + rx * math.cos(a), cy + ry * math.sin(a)))
    return pts


def draw_letters(draw, colour):
    w = STROKE
    # Z
    thick_polyline(draw, [(26, 64), (78, 64), (26, 192), (78, 192)], s(w), colour)
    # 9: loop, then a curved tail
    r, cx, cy = 20, 130, 102
    draw.ellipse([s(cx - r - w / 2), s(cy - r - w / 2), s(cx + r + w / 2), s(cy + r + w / 2)],
                 outline=colour, width=int(s(w)))
    thick_polyline(draw, bezier((150, 102), (150, 150), (146, 176), (124, 192)), s(w), colour)
    # 5: top bar, stem, bowl, base
    bowl = ellipse_arc(196, 155, 31, 37, -90, 90)
    thick_polyline(draw, [(220, 64), (186, 64), (186, 118), (196, 118)] + bowl[1:] + [(182, 192)],
                   s(w), colour)


def render(size, badge):
    canvas = Image.new("RGBA", (s(256), s(256)), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    if badge:
        draw.rounded_rectangle([0, 0, s(256) - 1, s(256) - 1], radius=s(56), fill=RED)
        draw_letters(draw, WHITE)
    else:
        draw_letters(draw, RED)
    return canvas.resize((size, size), Image.LANCZOS)


if __name__ == "__main__":
    badge = render(256, badge=True)
    badge.save(OUT + "z95-256.png")
    with open(OUT + "z95-64.rgba", "wb") as f:
        f.write(render(64, badge=True).tobytes())
    badge.save(OUT + "z95.ico", sizes=[(16, 16), (32, 32), (48, 48), (256, 256)])
    render(256, badge=False).save(OUT + "z95-text-256.png")
    print("rendered Z95 branding assets")
