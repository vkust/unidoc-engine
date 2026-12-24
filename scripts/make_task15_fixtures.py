#!/usr/bin/env python3
"""Generate PDF fixtures used by phase-1 regression tests.

Dev-only helper; needs `reportlab` and the existing
`tests/fixtures/images/embed_100x50.png` (made by `make_task12_fixtures.py`).
Creates:

- `tests/fixtures/full_page_image_text.pdf`: full-page raster background with a
  digital text layer and a vector table on top;
- `tests/fixtures/partial_scan.pdf`: single page with only a raster image
  covering ~54% of the page (must be routed to OCR);
- `tests/fixtures/digital_with_partial_figure.pdf`: page 1 digital text, page 2
  partial-page figure in an otherwise digital document (figure page must stay
  digital and become an image block);
- `tests/fixtures/scan_page_number.pdf`: full-page raster scan whose only text
  is a bottom-edge page number (`Page 12`) that OCR furniture removal strips,
  so the pipeline must fall back to a full-page image block.

The generated files are committed so Rust tests never need Python:

    python scripts/make_task15_fixtures.py
"""

from __future__ import annotations

import os
import tempfile
from pathlib import Path

from reportlab.pdfgen import canvas

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "tests" / "fixtures"
PNG = FIXTURES / "images" / "embed_100x50.png"

PAGE_W = 595.28
PAGE_H = 841.89


def draw_report_text(pdf: canvas.Canvas) -> None:
    pdf.setFont("Helvetica", 12)
    pdf.drawString(60, PAGE_H - 80, "Searchable background report: the text layer must survive.")
    pdf.drawString(
        60,
        PAGE_H - 100,
        "A full-page background image must not erase body text or table cells.",
    )


def make_full_page_image_text() -> None:
    path = FIXTURES / "full_page_image_text.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    pdf.drawImage(
        str(PNG),
        0,
        0,
        width=PAGE_W,
        height=PAGE_H,
        preserveAspectRatio=False,
        mask=None,
    )
    draw_report_text(pdf)
    # Two-column, two-row vector grid with cell text.
    x0, x1, x2 = 60.0, 210.0, 360.0
    y_top, y_mid, y_bot = 580.0, 540.0, 500.0
    for x in (x0, x1, x2):
        pdf.line(x, y_bot, x, y_top)
    for y in (y_top, y_mid, y_bot):
        pdf.line(x0, y, x2, y)
    pdf.setFont("Helvetica", 11)
    pdf.drawString(70, 555, "Region")
    pdf.drawString(220, 555, "Value")
    pdf.drawString(70, 515, "North")
    pdf.drawString(220, 515, "42")
    pdf.showPage()
    pdf.save()


def make_partial_scan() -> None:
    path = FIXTURES / "partial_scan.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    pdf.drawImage(
        str(PNG),
        70,
        120,
        width=450,
        height=600,
        preserveAspectRatio=False,
        mask=None,
    )
    pdf.showPage()
    pdf.save()


def make_sparse_digital_report() -> None:
    path = FIXTURES / "sparse_digital_report.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    pdf.setFont("Helvetica", 12)
    pdf.drawString(60, PAGE_H - 80, "Digital report page one with plenty of body text for the digital path.")
    pdf.showPage()
    # Blank page in the middle of a born-digital report.
    pdf.showPage()
    pdf.drawString(60, PAGE_H - 80, "Approved by: A. Clerk")
    pdf.showPage()
    pdf.save()


def make_digital_with_partial_figure() -> None:
    path = FIXTURES / "digital_with_partial_figure.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    pdf.setFont("Helvetica", 12)
    pdf.drawString(60, PAGE_H - 80, "Digital page one with plenty of body text for routing.")
    pdf.drawString(60, PAGE_H - 100, "The second page below contains only a partial figure image.")
    pdf.showPage()
    pdf.drawImage(
        str(PNG),
        100,
        150,
        width=400,
        height=500,
        preserveAspectRatio=False,
        mask=None,
    )
    # Short digital caption (16-39 chars) below the partial figure: must stay
    # digital and keep the caption text.
    pdf.setFont("Helvetica", 12)
    pdf.drawString(100, 110, "Figure 1. Partial schematic")
    pdf.showPage()
    pdf.save()


def make_scan_page_number() -> None:
    """Full-page raster with only a bottom-edge page number as text."""
    from PIL import Image, ImageDraw, ImageFont

    width, height = 1654, 2339
    img = Image.new("RGB", (width, height), (255, 255, 255))
    draw = ImageDraw.Draw(img)
    candidates = [
        Path(r"C:\Windows\Fonts\arial.ttf"),
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
        Path("/usr/share/fonts/dejavu/DejaVuSans.ttf"),
    ]
    font_path = next(path for path in candidates if path.exists())
    font = ImageFont.truetype(str(font_path), 44)
    text = "Page 12"
    bbox = draw.textbbox((0, 0), text, font=font)
    draw.text(
        ((width - (bbox[2] - bbox[0])) // 2, height - 140),
        text,
        font=font,
        fill=(0, 0, 0),
    )
    image_path = Path(tempfile.gettempdir()) / f"unidoc-scan-page-number-{os.getpid()}.png"
    img.save(image_path)
    try:
        path = FIXTURES / "scan_page_number.pdf"
        pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
        pdf.drawImage(
            str(image_path),
            0,
            0,
            width=PAGE_W,
            height=PAGE_H,
            preserveAspectRatio=False,
            mask=None,
        )
        pdf.showPage()
        pdf.save()
    finally:
        image_path.unlink(missing_ok=True)


def main() -> None:
    if not PNG.exists():
        raise SystemExit(f"missing {PNG}; run scripts/make_task12_fixtures.py first")
    make_full_page_image_text()
    make_partial_scan()
    make_digital_with_partial_figure()
    make_sparse_digital_report()
    make_scan_page_number()
    print(
        "wrote full_page_image_text.pdf, partial_scan.pdf, digital_with_partial_figure.pdf, "
        "sparse_digital_report.pdf, scan_page_number.pdf"
    )


if __name__ == "__main__":
    main()
