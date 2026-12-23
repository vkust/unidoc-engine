#!/usr/bin/env python3
"""Generate small image fixtures for `unidoc-ocr` tests.

Dev-only helper: run once from the repository root with a Python that has
Pillow installed to (re)create `tests/fixtures/images/`. The generated files
are committed so Rust tests never need Pillow:

    python scripts/make_test_fixtures.py
"""

from __future__ import annotations

import random
from pathlib import Path

from PIL import Image, features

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

    # WebP 30x20 (only if Pillow was built with WebP support).
    if features.check("webp"):
        save("sample.webp", two_halves(30, 20), format="WEBP", lossless=True)
    else:
        print("WARNING: Pillow has no WebP support; sample.webp was not written")

    # BMP 30x20.
    save("sample.bmp", two_halves(30, 20), format="BMP")

    # Ten deterministic pseudo-random bytes: not a valid image of any format.
    rng = random.Random(0x554E4944)  # "UNID"
    corrupt = OUT / "corrupt.png"
    corrupt.write_bytes(rng.randbytes(10))
    written.append(f"corrupt.png ({corrupt.stat().st_size} bytes)")

    for line in written:
        print(f"wrote {line}")


if __name__ == "__main__":
    main()
