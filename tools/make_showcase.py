#!/usr/bin/env python3
"""Build the Lumen Bar showcase art from real UI captures.

The backgrounds and editorial typography are drawn here; the top-bar strips,
music capsules, lyrics, tray icons, album art and controls are pixels captured
from the running Windows build in docs/. No bitmap editor or service is used.

Requires: Pillow + numpy on Windows (Segoe UI Variable is used for type).
Run from anywhere:  python tools/make_showcase.py
"""

from __future__ import annotations

from functools import lru_cache
from pathlib import Path
import os

import numpy as np
from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont


ROOT = Path(__file__).resolve().parents[1]
DOCS = ROOT / "docs"
OUT = DOCS / "showcase"
OUT.mkdir(parents=True, exist_ok=True)
FONTS = Path(os.environ.get("WINDIR", "C:/Windows")) / "Fonts"
RES = Image.Resampling.LANCZOS


def color(value: str, alpha: int | None = None):
    rgb = tuple(int(value[i : i + 2], 16) for i in (0, 2, 4))
    return rgb if alpha is None else rgb + (alpha,)


@lru_cache(maxsize=None)
def font(size: int, weight: str = "Regular"):
    face = ImageFont.truetype(str(FONTS / "SegUIVar.ttf"), size=size)
    face.set_variation_by_name(weight)
    return face


def mesh(width, height, top, bottom, blobs, *, seed=1, grain=0.0, vignette=0.0):
    """Soft mesh-gradient sky, authored as radial light fields."""
    t = np.linspace(0, 1, height, dtype=np.float32)[:, None, None]
    rgb = (
        np.array(color(top), dtype=np.float32)[None, None, :] * (1 - t)
        + np.array(color(bottom), dtype=np.float32)[None, None, :] * t
    ) / 255.0
    rgb = np.broadcast_to(rgb, (height, width, 3)).copy()
    xx = np.arange(width, dtype=np.float32)[None, :]
    yy = np.arange(height, dtype=np.float32)[:, None]
    for cx, cy, rx, ry, hue, strength, mode in blobs:
        energy = np.exp(-(((xx - cx) / rx) ** 2 + ((yy - cy) / ry) ** 2))
        amount = np.clip(energy * strength, 0.0, 1.0)[..., None]
        tint = np.array(color(hue), dtype=np.float32)[None, None, :] / 255.0
        if mode == "add":
            rgb += tint * amount
        else:
            rgb = rgb * (1 - amount) + tint * amount
    if vignette:
        dx = (xx - width * 0.5) / (width * 0.5)
        dy = (yy - height * 0.5) / (height * 0.5)
        rgb *= np.clip(1 - vignette * (dx * dx + dy * dy), 0.25, 1.0)[..., None]
    rgb = np.clip(rgb, 0.0, 1.0)
    if grain:
        noise = np.random.default_rng(seed).normal(0, grain, (height, width, 1))
        rgb += noise.astype(np.float32)
    data = (np.clip(rgb, 0.0, 1.0) * 255.0 + 0.5).astype(np.uint8)
    return Image.fromarray(data, "RGB").convert("RGBA")


@lru_cache(maxsize=None)
def rounded_mask(width: int, height: int, radius: int, ss: int = 3):
    big = Image.new("L", (width * ss, height * ss), 0)
    ImageDraw.Draw(big).rounded_rectangle(
        (0, 0, width * ss - 1, height * ss - 1), radius * ss, fill=255
    )
    return big.resize((width, height), RES)


def shade(base, mask, x, y, rgb, opacity, blur=0, dx=0, dy=0):
    """Colored, blurred silhouette behind or over a composition."""
    rgb = color(rgb) if isinstance(rgb, str) else tuple(rgb)
    alpha = Image.new("L", base.size, 0)
    alpha.paste(mask, (int(x + dx), int(y + dy)))
    if blur:
        alpha = alpha.filter(ImageFilter.GaussianBlur(blur))
    if opacity < 255:
        alpha = alpha.point(lambda value: value * opacity // 255)
    layer = Image.new("RGBA", base.size, rgb + (0,))
    layer.putalpha(alpha)
    base.alpha_composite(layer)


def tracked_width(text, face, spacing):
    return sum(face.getlength(ch) for ch in text) + max(0, len(text) - 1) * spacing


def tracked(draw, x, y, text, face, fill, spacing):
    for ch in text:
        draw.text((x, y), ch, font=face, fill=fill)
        x += face.getlength(ch) + spacing
    return x


def powered_badge(draw, right, top, *, light=False):
    """The DeepSeek credit, as a quiet capsule that travels with the artwork."""
    face = font(25, "Semibold Text")
    label = "POWERED BY DEEPSEEK"
    spacing = 2.4
    width = tracked_width(label, face, spacing) + 82
    left = right - width
    if light:
        fill, outline, ink = color("FFFFFF", 150), color("4D6BFE", 118), color("3042B5", 245)
    else:
        fill, outline, ink = color("4D6BFE", 46), color("91AAFF", 132), color("F1F5FF", 242)
    draw.rounded_rectangle((left, top, right, top + 50), radius=25, fill=fill, outline=outline, width=2)
    draw.ellipse((left + 25, top + 19, left + 37, top + 31), fill=color("6E8BFF" if not light else "4D6BFE"))
    tracked(draw, left + 52, top + 12, label, face, ink, spacing)
    return left


def gradient_word(base, xy, text, face, stops):
    box = face.getbbox(text)
    width, height = box[2] - box[0] + 8, box[3] - box[1] + 8
    mask = Image.new("L", base.size, 0)
    ImageDraw.Draw(mask).text(xy, text, font=face, fill=255)
    bounds = mask.getbbox()
    if bounds is None:
        return
    x0, y0, x1, y1 = bounds
    u = np.linspace(0, 1, max(1, x1 - x0), dtype=np.float32)[:, None]
    palette = np.array([color(s) for s in stops], dtype=np.float32)
    stops_at = np.linspace(0, 1, len(stops))
    row = np.stack([np.interp(u[:, 0], stops_at, palette[:, k]) for k in range(3)], axis=-1)
    pixels = np.repeat(row[None, :, :], max(1, y1 - y0), axis=0)
    pixels = np.clip(pixels + 0.5, 0, 255).astype(np.uint8)
    gradient = Image.new("RGBA", base.size, (0, 0, 0, 0))
    gradient.paste(Image.fromarray(pixels, "RGB"), (x0, y0))
    gradient.putalpha(mask)
    base.alpha_composite(gradient)


def place_capture(base, capture, x, y, width, height, radius, *, shadow=None, glow=None):
    capture = capture.convert("RGB").resize((width, height), RES).convert("RGBA")
    mask = rounded_mask(width, height, radius)
    if glow:
        shade(base, mask, x, y, *glow)
    if shadow:
        rgb, opacity, blur, dy = shadow
        shade(base, mask, x, y, rgb, opacity, blur=blur, dy=dy)
    capture.putalpha(mask)
    base.alpha_composite(capture, (x, y))


def dark_sky(width, height, *, seed=7):
    return mesh(
        width, height, "050814", "0E0A21",
        [
            (width * 0.77, height * 0.28, width * 0.28, height * 0.38, "14B8D4", 0.30, "add"),
            (width * 0.55, height * 0.64, width * 0.33, height * 0.37, "6747FF", 0.42, "add"),
            (width * 0.24, height * 0.83, width * 0.25, height * 0.28, "E63D87", 0.12, "add"),
            (width * 0.14, height * 0.17, width * 0.22, height * 0.22, "1D5DEB", 0.16, "add"),
        ],
        seed=seed, grain=0.0009, vignette=0.26,
    )


def build_hero():
    width, height = 2400, 1350
    hero = dark_sky(width, height)
    draw = ImageDraw.Draw(hero, "RGBA")

    face = font(32, "Semibold Text")
    brand = "LUMEN BAR   /   FOR WINDOWS"
    tracked_width_brand = tracked_width(brand, face, 11)
    tracked(draw, (width - tracked_width_brand) / 2, 82, brand, face, color("F4F7FF", 232), 11)

    title_face = font(154, "Bold Display")
    lead, tail = "Liquid glass,", " natively alive."
    total = draw.textlength(lead, font=title_face) + draw.textlength(tail, font=title_face)
    while total > 2140:
        title_face = font(title_face.size - 2, "Bold Display")
        total = draw.textlength(lead, font=title_face) + draw.textlength(tail, font=title_face)
    left = (width - total) / 2
    draw.text((left, 142), lead, font=title_face, fill=color("F8FAFF"))
    gradient_word(
        hero, (left + draw.textlength(lead, font=title_face), 142), tail, title_face,
        ["87FFE8", "8EDCFF", "B4B8FF", "E9B5FF"],
    )

    body = font(46, "Regular")
    for i, line in enumerate((
        "Real liquid glass. Live lyrics. Native music controls.",
        "One living surface for Windows 11.",
    )):
        line_width = draw.textlength(line, font=body)
        draw.text(((width - line_width) / 2, 350 + i * 62), line, font=body, fill=color("CCD6EA", 244))

    labels = ("NATIVE RUST", "GPU GLASS", "OPEN SOURCE", "POWERED BY DEEPSEEK")
    accents = ("71F6DF", "A7B7FF", "FFA8D8", "8FA8FF")
    chip_face = font(26, "Semibold Text")
    widths = [tracked_width(label, chip_face, 2.2) + 92 for label in labels]
    gap = 24
    cursor = (width - sum(widths) - gap * (len(widths) - 1)) / 2
    for label, accent, chip_width in zip(labels, accents, widths):
        draw.rounded_rectangle((cursor, 494, cursor + chip_width, 548), radius=27,
                               fill=color("FFFFFF", 15), outline=color("FFFFFF", 44), width=2)
        draw.ellipse((cursor + 29, 516, cursor + 41, 528), fill=color(accent))
        tracked(draw, cursor + 55, 510, label, chip_face, color("F1F5FF", 235), 2.2)
        cursor += chip_width + gap

    sx, sy, sw, sh = 140, 620, 2120, 630
    stage = mesh(
        sw, sh, "061020", "17102E",
        [
            (sw * 0.78, sh * 0.55, sw * 0.30, sh * 0.65, "0E7490", 0.34, "add"),
            (sw * 0.57, sh * 0.84, sw * 0.30, sh * 0.60, "6D28D9", 0.52, "add"),
            (sw * 0.28, sh * 0.92, sw * 0.24, sh * 0.46, "DB2777", 0.22, "add"),
        ],
        seed=11, grain=0.0009,
    )
    # The real 1920x38 edge-mode capture, scaled as one unbroken surface.
    raw = Image.open(DOCS / "topbar-left-lyrics.png").convert("RGB")
    bar_h = round(raw.height * sw / raw.width)
    stage.alpha_composite(raw.resize((sw, bar_h), RES).convert("RGBA"), (0, 0))

    sd = ImageDraw.Draw(stage, "RGBA")
    tracked(sd, 112, 141, "01   /   ADAPTIVE LIQUID GLASS", font(26, "Semibold Text"), color("79F4E3", 245), 2.4)
    head = font(88, "Bold Display")
    sd.text((110, 184), "Never the same", font=head, fill=color("F7F9FF"))
    gradient_word(stage, (110, 274), "surface twice.", head, ["F4FAFF", "9FF9ED", "BAB5FF"])
    notes = font(37, "Regular")
    for i, line in enumerate((
        "GPU-blurred glass that follows your wallpaper,",
        "adapts its tint to the app in front, and slips",
        "quietly away for fullscreen.",
    )):
        sd.text((112, 422 + i * 50), line, font=notes, fill=color("D3DDF2", 228))

    island = Image.open(DOCS / "music-island-final-expanded.png")
    iw, ih = 796, 322
    ix, iy = sw - 88 - iw, 151
    place_capture(stage, island, ix, iy, iw, ih, 55, glow=("FFB86B", 42, 72, 0),
                  shadow=("000000", 148, 30, 24))
    caption = "REAL UI CAPTURE   /   EXPANDED LIGHT GLASS"
    cap_face = font(22, "Semibold Text")
    cap_width = tracked_width(caption, cap_face, 2.3)
    tracked(sd, ix + (iw - cap_width) / 2, 510, caption, cap_face, color("D6D9F1", 185), 2.3)

    mask = rounded_mask(sw, sh, 54)
    stage.putalpha(ImageChops.multiply(stage.getchannel("A"), mask))
    shade(hero, mask, sx, sy, (0, 0, 0), 165, blur=48, dy=32)
    hero.alpha_composite(stage, (sx, sy))
    outline = ImageDraw.Draw(hero, "RGBA")
    outline.rounded_rectangle((sx, sy, sx + sw - 1, sy + sh - 1), radius=54,
                              outline=color("FFFFFF", 38), width=2)
    path = OUT / "01-hero.png"
    hero.convert("RGB").save(path, optimize=True)
    return path


def build_now_playing():
    width, height = 2000, 1125
    poster = mesh(
        width, height, "FFF2E7", "E7E4FF",
        [
            (1690, 80, 620, 460, "FF9471", 0.26, "mix"),
            (1820, 930, 650, 430, "58D9C8", 0.27, "mix"),
            (820, 900, 610, 360, "83BFFF", 0.23, "mix"),
            (230, 700, 430, 320, "C7AAFF", 0.17, "mix"),
        ],
        seed=23, grain=0.00045,
    )
    draw = ImageDraw.Draw(poster, "RGBA")
    tracked(draw, 140, 94, "MUSIC ISLAND   /   WINDOWS MEDIA SESSION", font(26, "Semibold Text"),
            color("3C4C6B", 220), 3.0)
    powered_badge(draw, 1860, 82, light=True)
    head = font(140, "Bold Display")
    draw.text((134, 153), "Now playing.", font=head, fill=color("101C38"))
    gradient_word(poster, (134, 300), "In its own light.", head, ["11233F", "214D86", "5848C4", "7A45CC"])
    body = font(42, "Regular")
    for i, line in enumerate((
        "Album art, transport controls and a scrubbable progress line —",
        "right where you're already looking.",
    )):
        draw.text((140, 514 + i * 58), line, font=body, fill=color("33415F", 240))

    feature_face = font(39, "Semibold Text")
    accents = ("2C8DDA", "38A89A", "A46AD9")
    for i, (line, accent) in enumerate(zip((
        "Album-aware glass tint",
        "Previous, pause and next commands",
        "Drag-to-seek with live time",
    ), accents)):
        y = 204 + i * 82
        draw.ellipse((1280, y + 16, 1298, y + 34), fill=color(accent))
        draw.text((1322, y), line, font=feature_face, fill=color("172745", 242))
    small = font(31, "Regular")
    draw.text((1322, 464), "The music keeps playing. So does the glass.", font=small, fill=color("53617D", 235))

    island = Image.open(DOCS / "music-island-final-expanded.png")
    iw, ih = 1109, 449
    ix, iy = (width - iw) // 2, 588
    place_capture(poster, island, ix, iy, iw, ih, 76, glow=("FFFFFF", 105, 34, 0),
                  shadow=("243152", 70, 40, 26))
    note = "LUMEN BAR   /   REAL UI CAPTURE — EXPANDED LIGHT GLASS"
    note_face = font(23, "Semibold Text")
    note_width = tracked_width(note, note_face, 2.6)
    tracked(draw, (width - note_width) / 2, 1068, note, note_face, color("303E62", 165), 2.6)
    path = OUT / "02-now-playing.png"
    poster.convert("RGB").save(path, optimize=True)
    return path


def slice_capture(box, width, blur_percent=55):
    raw = Image.open(DOCS / "topbar-left-lyrics.png").convert("RGB")
    piece = raw.crop(box)
    height = round(piece.height * width / piece.width)
    piece = piece.resize((width, height), RES)
    return piece.filter(ImageFilter.UnsharpMask(radius=1.15, percent=blur_percent, threshold=2))


def build_details():
    width, height = 2000, 1125
    poster = dark_sky(width, height, seed=31)
    poster = poster.filter(ImageFilter.GaussianBlur(0.01))
    draw = ImageDraw.Draw(poster, "RGBA")
    tracked(draw, 118, 78, "A CLOSER LOOK   /   REAL UI CAPTURES", font(26, "Semibold Text"),
            color("7FEFE0", 240), 2.8)
    powered_badge(draw, 1888, 70)
    head = font(122, "Bold Display")
    draw.text((112, 127), "Small details,", font=head, fill=color("F7F9FF"))
    gradient_word(poster, (112, 252), "obsessively crafted.", head, ["F1F8FF", "9FF7EA", "BDB4FF", "F0B4ED"])

    intro = font(40, "Regular")
    for i, line in enumerate(("Three quiet details that make", "Lumen feel alive at a glance.")):
        draw.text((1216, 172 + i * 55), line, font=intro, fill=color("D5DDF2", 232))
    tracked(draw, 1218, 305, "MAGNIFIED FROM THE RUNNING WINDOWS BUILD", font(22, "Semibold Text"),
            color("9BAED0", 210), 2.0)

    rows = [
        ("01", "Lyrics that keep time",
         ("Synced line-by-line, with translation.", "Long lines truncate cleanly."),
         (0, 0, 500, 38), 1020, "71F6DF"),
        ("02", "A music island in glass",
         ("Album art and playback state at a glance.", "Hover to unfold the full transport."),
         (790, 0, 1110, 38), 1020, "BBB0FF"),
        ("03", "Everything within reach",
         ("Tray, volume, battery and clock in soft glass.", "Colored to match your wallpaper."),
         (1370, 0, 1920, 38), 1020, "FFADDA"),
    ]
    top = 460
    row_h, gap = 184, 19
    for index, (number, title, notes, box, target_width, accent) in enumerate(rows):
        y = top + index * (row_h + gap)
        draw.rounded_rectangle((112, y, 1888, y + row_h), radius=34,
                               fill=color("FFFFFF", 12), outline=color("FFFFFF", 34), width=2)
        tracked(draw, 152, y + 35, number, font(25, "Semibold Text"), color(accent, 250), 2.2)
        draw.text((218, y + 24), title, font=font(43, "Semibold Text"), fill=color("F5F7FF"))
        note_face = font(29, "Regular")
        for j, line in enumerate(notes):
            draw.text((153, y + 90 + j * 39), line, font=note_face, fill=color("C2CDE3", 230))
        capture = slice_capture(box, target_width)
        cx = 1858 - target_width
        cy = y + (row_h - capture.height) // 2
        r = min(30, capture.height // 2 - 1)
        place_capture(poster, capture, cx, cy, capture.width, capture.height, r,
                      shadow=("000000", 90, 16, 8))

    path = OUT / "03-closeup.png"
    poster.convert("RGB").save(path, optimize=True)
    return path


if __name__ == "__main__":
    for builder in (build_hero, build_now_playing, build_details):
        image_path = builder()
        with Image.open(image_path) as image:
            print(f"{image_path.relative_to(ROOT)}  {image.width}x{image.height}  {image_path.stat().st_size:,} bytes")
