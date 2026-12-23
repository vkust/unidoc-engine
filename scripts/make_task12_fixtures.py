#!/usr/bin/env python3
"""Generate PDF fixtures used by the `unidoc-engine` pipeline tests.

Dev-only helper: run once from the repository root with a Python that has
`pypdf`, `reportlab` and `Pillow` installed to (re)create:

- `tests/fixtures/images/embed_100x50.png` (embedded raster image)
- `tests/fixtures/image_page.pdf` (digital page with >=40 chars and one 100x50 PNG)
- `tests/fixtures/mixed.pdf` (page 1 digital + page 1 scanned)
- `tests/fixtures/encrypted.pdf` (user password "secret")

The generated files are committed so Rust tests never need Python:

    python scripts/make_task12_fixtures.py
"""

from __future__ import annotations

from pathlib import Path

from PIL import Image, ImageDraw
from pypdf import PdfReader, PdfWriter
from reportlab.pdfgen import canvas

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "tests" / "fixtures"
IMAGES = FIXTURES / "images"

PAGE_W = 595.28
PAGE_H = 841.89


def make_embed_png() -> Path:
    """Create a deterministic 100x50 RGB PNG (no alpha channel)."""
    path = IMAGES / "embed_100x50.png"
    IMAGES.mkdir(parents=True, exist_ok=True)
    image = Image.new("RGB", (100, 50), (255, 255, 255))
    draw = ImageDraw.Draw(image)
    draw.rectangle([0, 0, 99, 49], outline=(31, 41, 55), width=2)
    draw.rectangle([8, 8, 91, 41], fill=(219, 234, 254), outline=(100, 116, 139), width=1)
    draw.line([8, 41, 91, 8], fill=(220, 38, 38), width=3)
    image.save(path, format="PNG")
    return path


def make_image_page(png_path: Path) -> None:
    """Digital page with the required sentence and the 100x50 PNG at (100, 400)."""
    path = FIXTURES / "image_page.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    pdf.setTitle("Embedded Image Page")
    pdf.setFont("Helvetica", 11)
    pdf.drawString(
        50,
        790,
        "Annual Service Report: embedded figure below.",
    )
    pdf.drawString(
        50,
        775,
        "This page has plenty of digital text for the native path.",
    )
    pdf.drawImage(
        str(png_path),
        100,
        400,
        width=100,
        height=50,
        preserveAspectRatio=False,
        mask=None,
    )
    pdf.showPage()
    pdf.save()


def make_mixed() -> None:
    """First page of the digital report + first page of the scanned letter."""
    writer = PdfWriter()
    for source in (
        FIXTURES / "corpus" / "01_digital_report.pdf",
        FIXTURES / "corpus" / "06_scan_english.pdf",
    ):
        reader = PdfReader(str(source))
        writer.add_page(reader.pages[0])
    with open(FIXTURES / "mixed.pdf", "wb") as handle:
        writer.write(handle)


def make_encrypted() -> None:
    """First page of quarterly-review.pdf encrypted with user password `secret`."""
    reader = PdfReader(str(FIXTURES / "quarterly-review.pdf"))
    writer = PdfWriter()
    writer.add_page(reader.pages[0])
    writer.encrypt("secret")
    with open(FIXTURES / "encrypted.pdf", "wb") as handle:
        writer.write(handle)


def main() -> None:
    FIXTURES.mkdir(parents=True, exist_ok=True)
    png = make_embed_png()
    make_image_page(png)
    make_mixed()
    make_encrypted()
    print("wrote mixed.pdf, encrypted.pdf, image_page.pdf, images/embed_100x50.png")


if __name__ == "__main__":
    main()
