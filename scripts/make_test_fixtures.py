#!/usr/bin/env python3
"""Generate small image fixtures for `unidoc-ocr` tests.

Dev-only helper: run once from the repository root with a Python that has
Pillow installed to (re)create `tests/fixtures/images/`. The generated files
are committed so Rust tests never need Pillow:

    python scripts/make_test_fixtures.py
"""

from __future__ import annotations

import io
import json
import random
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont, features

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "tests" / "fixtures" / "images"


def two_halves(width: int, height: int) -> Image.Image:
    """RGB image: left half red, right half blue."""
    img = Image.new("RGB", (width, height))
    half = width // 2
    img.paste((255, 0, 0), (0, 0, half, height))
    img.paste((0, 0, 255), (half, 0, width, height))
    return img


def solid(width: int, height: int, color: tuple[int, int, int]) -> Image.Image:
    return Image.new("RGB", (width, height), color)


def _style_font(bold: bool, italic: bool, size: int = 32) -> ImageFont.FreeTypeFont:
    """Arial 32px from Windows Fonts, with DejaVuSans fallback."""
    arial = "arialbd.ttf" if bold else "ariali.ttf" if italic else "arial.ttf"
    dejavu = (
        "DejaVuSans-Bold.ttf" if bold else "DejaVuSans-Oblique.ttf" if italic else "DejaVuSans.ttf"
    )
    candidates = [
        Path(r"C:\Windows\Fonts") / arial,
        Path("/usr/share/fonts/truetype/dejavu") / dejavu,
        Path("/usr/share/fonts/dejavu") / dejavu,
    ]
    for path in candidates:
        if path.exists():
            return ImageFont.truetype(str(path), size)
    raise FileNotFoundError(f"no suitable font found among {candidates}")


def make_styles_fixture() -> tuple[Image.Image, dict[str, object]]:
    """480x220 white image with regular/bold/italic/blue 32px Arial lines."""
    img = Image.new("RGB", (480, 220), (255, 255, 255))
    draw = ImageDraw.Draw(img)
    entries = [
        ("regular", "Regular text", False, False, (0, 0, 0), (10, 10)),
        ("bold", "Bold text", True, False, (0, 0, 0), (10, 60)),
        ("italic", "Italic text", False, True, (0, 0, 0), (10, 110)),
        ("blue", "Blue text", False, False, (29, 111, 182), (10, 160)),
    ]
    meta: dict[str, object] = {}
    for key, text, bold, italic, color, xy in entries:
        font = _style_font(bold, italic)
        draw.text(xy, text, font=font, fill=color)
        meta[key] = [int(v) for v in draw.textbbox(xy, text, font=font)]
    meta["blue_color"] = "#1D6FB6"
    return img, meta


def make_styles_dark_fixture() -> tuple[Image.Image, dict[str, object]]:
    """480x220 dark filled image (#1F2937) with light regular/bold/italic/gold lines."""
    img = Image.new("RGB", (480, 220), (31, 41, 55))
    draw = ImageDraw.Draw(img)
    entries = [
        ("regular", "Regular text", False, False, (255, 255, 255), (10, 10)),
        ("bold", "Bold text", True, False, (255, 255, 255), (10, 60)),
        ("italic", "Italic text", False, True, (255, 255, 255), (10, 110)),
        ("gold", "Gold text", False, False, (255, 215, 0), (10, 160)),
    ]
    meta: dict[str, object] = {}
    for key, text, bold, italic, color, xy in entries:
        font = _style_font(bold, italic)
        draw.text(xy, text, font=font, fill=color)
        meta[key] = [int(v) for v in draw.textbbox(xy, text, font=font)]
    meta["gold_color"] = "#FFD700"
    return img, meta


def make_borderless_table_fixture() -> tuple[Image.Image, dict[str, object]]:
    """1040x440 borderless 4x4 OCR table with a dark filled header row.

    Header cells are white bold text on a #1F2937 fill; body cells are black
    text on white, with right-aligned numeric columns and one wrapped cell
    ("Record" / "quarter"). `lines` records the OCR line boxes/text expected
    for each visual cell line; the Rust layout tests feed them as OCR input.
    """
    width, height = 1040, 440
    white = (255, 255, 255)
    black = (0, 0, 0)
    header_fill = (31, 41, 55)
    img = Image.new("RGB", (width, height), white)
    draw = ImageDraw.Draw(img)
    draw.rectangle([36, 40, 1004, 112], fill=header_fill)
    header_font = _style_font(True, False, 28)
    body_font = _style_font(False, False, 24)
    col_bounds = [(50, 300), (320, 560), (580, 760), (780, 990)]
    entries: list[dict[str, object]] = []

    def record(text: str, xy: tuple[float, float], font: ImageFont.FreeTypeFont) -> None:
        bbox = draw.textbbox(xy, text, font=font)
        entries.append({"text": text, "bbox": [int(round(v)) for v in bbox]})

    def draw_centered(text: str, x0: int, x1: int, center_y: float, font, fill) -> None:
        left, top, right, bottom = draw.textbbox((0, 0), text, font=font)
        x = x0 + (x1 - x0 - (right - left)) / 2.0 - left
        y = center_y - (bottom - top) / 2.0 - top
        draw.text((x, y), text, font=font, fill=fill)
        record(text, (x, y), font)

    def draw_left(text: str, x0: int, y_top: float, font, fill) -> None:
        left, top, _, _ = draw.textbbox((0, 0), text, font=font)
        xy = (x0 - left, y_top - top)
        draw.text(xy, text, font=font, fill=fill)
        record(text, xy, font)

    def draw_right(text: str, x1: int, y_top: float, font, fill) -> None:
        _, top, right, _ = draw.textbbox((0, 0), text, font=font)
        xy = (x1 - right, y_top - top)
        draw.text(xy, text, font=font, fill=fill)
        record(text, xy, font)

    header_y = (40 + 112) / 2.0
    for text, (x0, x1) in zip(("Region", "Revenue", "Change", "Comment"), col_bounds):
        draw_centered(text, x0, x1, header_y, header_font, white)

    body_rows = (
        (146.0, ("North America", "1,240", "+12%", "Record")),
        (236.0, ("Europe", "980", "+4%", "Steady")),
        (326.0, ("Asia Pacific", "1,510", "+18%", "Expanding")),
    )
    for y_top, (region, revenue, change, comment) in body_rows:
        draw_left(region, 70, y_top, body_font, black)
        draw_right(revenue, 540, y_top, body_font, black)
        draw_right(change, 740, y_top, body_font, black)
        draw_left(comment, 800, y_top, body_font, black)
        if comment == "Record":
            draw_left("quarter", 800, y_top + 28.0, body_font, black)

    meta: dict[str, object] = {
        "header_fill": "#1F2937",
        "header_color": "#FFFFFF",
        "body_color": "#000000",
        "lines": entries,
    }
    return img, meta


def make_ocr_preprocess_fixtures() -> dict[str, Image.Image]:
    """Deterministic scan fixtures for `unidoc_ocr::preprocess`.

    * `ocr_upright.png`: clean upright three-line page (no-op control);
    * `ocr_lowdpi.png`: the same lines at 11 px font (line height < 20 px);
    * `ocr_skew_shadow.png`: lines rotated 4 degrees with a diagonal
      illumination gradient and deterministic JPEG noise.
    """
    black = (0, 0, 0)
    white = (255, 255, 255)
    lines = ["Annual Report", "Invoice 5828", "Total 1,234.56"]

    upright = Image.new("RGB", (900, 420), white)
    draw = ImageDraw.Draw(upright)
    font = _style_font(False, False, 42)
    for text, y in zip(lines, (80, 190, 300)):
        draw.text((70, y), text, font=font, fill=black)

    lowdpi = Image.new("RGB", (520, 180), white)
    draw = ImageDraw.Draw(lowdpi)
    small = _style_font(False, False, 11)
    for text, y in zip(lines, (30, 62, 94)):
        draw.text((24, y), text, font=small, fill=black)

    page = Image.new("RGB", (1000, 520), white)
    draw = ImageDraw.Draw(page)
    font = _style_font(False, False, 44)
    for text, y in zip(lines, (110, 230, 350)):
        draw.text((110, y), text, font=font, fill=black)
    # PIL rotates counter-clockwise for positive angles; expand keeps the
    # full rotated content visible so the original is bigger than the page.
    rotated = page.rotate(4.0, resample=Image.BICUBIC, expand=True, fillcolor=white)
    width, height = rotated.size
    pixels = rotated.load()
    for y in range(height):
        fy = 1.0 - 0.18 * (y / max(1, height - 1))
        for x in range(width):
            fx = 1.0 - 0.30 * (x / max(1, width - 1))
            r, g, b = pixels[x, y]
            shade = fx * fy
            pixels[x, y] = (int(r * shade), int(g * shade), int(b * shade))
    rng = random.Random(0x0C0FFEE)
    noise = Image.new("L", (width, height))
    noise.putdata([rng.randint(-10, 10) for _ in range(width * height)])
    noisy = Image.new("RGB", (width, height))
    source_px = rotated.load()
    noise_px = noise.load()
    noisy_px = noisy.load()
    for y in range(height):
        for x in range(width):
            delta = noise_px[x, y]
            r, g, b = source_px[x, y]
            noisy_px[x, y] = (
                max(0, min(255, r + delta)),
                max(0, min(255, g + delta)),
                max(0, min(255, b + delta)),
            )
    buffer = io.BytesIO()
    noisy.save(buffer, format="JPEG", quality=60)
    buffer.seek(0)
    skewed = Image.open(buffer).convert("RGB")

    return {
        "ocr_upright.png": upright,
        "ocr_lowdpi.png": lowdpi,
        "ocr_skew_shadow.png": skewed,
    }


def make_tiff_fixtures() -> None:
    """Bilevel fax-style TIFFs (Group4/Group3) and a palette-indexed TIFF."""
    OUT.mkdir(parents=True, exist_ok=True)
    # 13x7 is deliberately not byte-aligned: the last 3 bits of each row are
    # padding that the decoder must ignore. 1 = white, 0 = black.
    image = Image.new("1", (13, 7), 1)
    draw = ImageDraw.Draw(image)
    draw.rectangle([1, 1, 5, 5], fill=0)
    draw.point((10, 2), fill=0)
    draw.point((12, 6), fill=0)
    for compression in ("group4", "group3"):
        image.save(OUT / f"bilevel_{compression}.tiff", format="TIFF", compression=compression)
    palette = Image.new("P", (8, 4))
    palette.putpalette([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0] + [0] * (768 - 12))
    palette.putdata([0, 1, 2, 3, 3, 2, 1, 0, 0, 1, 2, 3, 0, 1, 2, 3, 2, 2, 1, 1, 0, 0, 3, 3, 1, 1, 1, 1, 2, 2, 2, 2])
    palette.save(OUT / "palette.tiff", format="TIFF", compression="raw")


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    written: list[str] = []

    def save(name: str, img: Image.Image, **kwargs) -> None:
        path = OUT / name
        img.save(path, **kwargs)
        written.append(f"{name} ({path.stat().st_size} bytes)")

    # PNG and JPEG: 40x20, left red / right blue. Both should keep original
    # bytes because there is no alpha and no EXIF rotation.
    save("sample.png", two_halves(40, 20), format="PNG")
    save("sample.jpg", two_halves(40, 20), format="JPEG", quality=95)

    # Same stored 40x20 pixels with EXIF Orientation=6 (rotate 90 CW on
    # display): decoders must apply the rotation (becoming 20x40) and drop
    # the original bytes.
    exif = Image.Exif()
    exif[0x0112] = 6
    save("rotated_exif.jpg", two_halves(40, 20), format="JPEG", quality=95, exif=exif)

    # RGBA PNG: left half opaque red, right half fully transparent blue.
    # Flattening onto white must turn the right half white.
    alpha = Image.new("RGBA", (20, 10))
    alpha.paste((255, 0, 0, 255), (0, 0, 10, 10))
    alpha.paste((0, 0, 255, 0), (10, 0, 20, 10))
    save("alpha.png", alpha, format="PNG")

    # Multi-frame TIFF: frame 0 red, frame 1 blue (both 30x20 RGB).
    save(
        "multi.tiff",
        solid(30, 20, (255, 0, 0)),
        format="TIFF",
        save_all=True,
        append_images=[solid(30, 20, (0, 0, 255))],
    )

    # Multi-frame GIF: frame 0 red, frame 1 blue (30x20, palette).
    save(
        "multi.gif",
        solid(30, 20, (255, 0, 0)).convert("P", palette=Image.Palette.ADAPTIVE),
        format="GIF",
        save_all=True,
        append_images=[solid(30, 20, (0, 0, 255)).convert("P", palette=Image.Palette.ADAPTIVE)],
        duration=100,
        loop=0,
    )

    # Bilevel Group4/Group3 fax TIFFs and a palette-indexed TIFF.
    make_tiff_fixtures()
    for name in ("bilevel_group4.tiff", "bilevel_group3.tiff", "palette.tiff"):
        path = OUT / name
        written.append(f"{name} ({path.stat().st_size} bytes)")

    # WebP 30x20 (only if Pillow was built with WebP support).
    if features.check("webp"):
        save("sample.webp", two_halves(30, 20), format="WEBP", lossless=True)
    else:
        print("WARNING: Pillow has no WebP support; sample.webp was not written")

    # BMP 30x20.
    save("sample.bmp", two_halves(30, 20), format="BMP")

    # Style estimation fixture: four 32px Arial lines + text bboxes.
    styles_img, styles_meta = make_styles_fixture()
    save("styles.png", styles_img, format="PNG")
    styles_json = OUT / "styles.json"
    styles_json.write_text(json.dumps(styles_meta, indent=2) + "\n", encoding="utf-8")
    written.append(f"styles.json ({styles_json.stat().st_size} bytes)")

    # Dark-fill style fixture: white/gold text on a #1F2937 panel.
    dark_styles_img, dark_styles_meta = make_styles_dark_fixture()
    save("styles_dark.png", dark_styles_img, format="PNG")
    dark_styles_json = OUT / "styles_dark.json"
    dark_styles_json.write_text(
        json.dumps(dark_styles_meta, indent=2) + "\n", encoding="utf-8"
    )
    written.append(f"styles_dark.json ({dark_styles_json.stat().st_size} bytes)")

    # Borderless OCR table fixture: dark header fill with white bold text and
    # white body rows with black text and one wrapped cell.
    borderless_img, borderless_meta = make_borderless_table_fixture()
    save("borderless_table.png", borderless_img, format="PNG")
    borderless_json = OUT / "borderless_table.json"
    borderless_json.write_text(
        json.dumps(borderless_meta, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    written.append(f"borderless_table.json ({borderless_json.stat().st_size} bytes)")

    # Scan preprocessing fixtures: clean upright control, low-DPI text and a
    # skewed/shadowed/noisy page.
    for name, image in make_ocr_preprocess_fixtures().items():
        save(name, image, format="PNG")

    # Ten deterministic pseudo-random bytes: not a valid image of any format.
    rng = random.Random(0x554E4944)  # "UNID"
    corrupt = OUT / "corrupt.png"
    corrupt.write_bytes(rng.randbytes(10))
    written.append(f"corrupt.png ({corrupt.stat().st_size} bytes)")

    for line in written:
        print(f"wrote {line}")


if __name__ == "__main__":
    main()
