#!/usr/bin/env python3
"""Generate vector-table/form fixtures for `unidoc-layout` tests.

Dev-only helper; needs `reportlab`. Creates:

- `tests/fixtures/form_grid.pdf`: one page with several disconnected form
  grids (merged cells, white unstroked fills, a partial-border two-column
  table whose outer verticals are missing, a caption + boxed-digit grid with a
  2 pt gap between rows, and a table with a rotated vertical header). It also
  contains checkbox squares and a single bordered frame that must not become
  tables.
- `tests/fixtures/borderless_table.pdf`: aligned columns without any ruling
  lines (header + numeric rows) plus a short caption.
- `tests/fixtures/prose_no_tables.pdf`: negative page with a letterhead rule,
  underlined heading, two-column prose and a single-cell frame; no tables.

The generated files are committed so Rust tests never need Python:

    python scripts/make_form_fixtures.py
"""

from __future__ import annotations

from pathlib import Path

from reportlab.pdfgen import canvas

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "tests" / "fixtures"

PAGE_W = 595.28
PAGE_H = 841.89


def line(pdf: canvas.Canvas, x0: float, y0: float, x1: float, y1: float, width: float = 0.5) -> None:
    """Draw a line using top-left page coordinates (y grows downwards)."""
    pdf.setLineWidth(width)
    pdf.line(x0, PAGE_H - y0, x1, PAGE_H - y1)


def rect(
    pdf: canvas.Canvas,
    x: float,
    top: float,
    width: float,
    height: float,
    *,
    stroke: bool = False,
    fill: bool = False,
    color: tuple[float, float, float] = (0, 0, 0),
) -> None:
    pdf.saveState()
    pdf.setLineWidth(0.5)
    if stroke:
        pdf.setStrokeColorRGB(*color)
    if fill:
        pdf.setFillColorRGB(*color)
    pdf.rect(x, PAGE_H - top - height, width, height, stroke=1 if stroke else 0, fill=1 if fill else 0)
    pdf.restoreState()


def text(
    pdf: canvas.Canvas,
    x: float,
    baseline_top: float,
    value: str,
    *,
    size: float = 10.0,
    bold: bool = False,
) -> None:
    pdf.setFont("Helvetica-Bold" if bold else "Helvetica", size)
    pdf.setFillColorRGB(0, 0, 0)
    pdf.drawString(x, PAGE_H - baseline_top, value)


def make_form_grid() -> None:
    path = FIXTURES / "form_grid.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    text(pdf, 40, 42, "Vendor registration form", size=14, bold=True)

    # Grid A: 3x3 grid with merged cells, a blue header fill and a white
    # unstroked cell overlay that must not act as a boundary or background.
    xs = [50.0, 140.0, 230.0, 330.0]
    ys = [80.0, 120.0, 150.0, 180.0]
    rect(pdf, 50, 80, 90, 40, fill=True, color=(0xDB / 255, 0xEA / 255, 0xFE / 255))  # #DBEAFE
    line(pdf, 50, 80, 330, 80)
    line(pdf, 50, 120, 230, 120)  # row 0/1 boundary missing over col 2 (rowspan)
    line(pdf, 50, 150, 330, 150)
    line(pdf, 50, 180, 330, 180)
    line(pdf, 50, 80, 50, 180)
    line(pdf, 140, 80, 140, 150)  # col 0/1 boundary missing in row 2 (colspan)
    line(pdf, 230, 80, 230, 180)
    line(pdf, 330, 80, 330, 180)
    # White fill over cell (row 1, col 1): intentionally not a boundary.
    rect(pdf, 140, 120, 90, 30, fill=True, color=(1.0, 1.0, 1.0))
    text(pdf, 60, 94, "Item", bold=True)
    text(pdf, 150, 94, "Qty", bold=True)
    text(pdf, 240, 94, "Notes", bold=True)
    text(pdf, 60, 136, "Widget")
    text(pdf, 150, 136, "12")
    text(pdf, 60, 168, "Total")
    text(pdf, 240, 168, "42")

    # Grid B: partial border. Horizontal rules plus one internal vertical
    # divider; the outer vertical borders are absent.
    bx0, bx1, bx2 = 350.0, 450.0, 560.0
    bys = [80.0, 112.0, 142.0, 170.0]
    for y in bys:
        line(pdf, bx0, y, bx2, y)
    line(pdf, bx1, bys[0], bx1, bys[-1])
    for row, (left, right) in enumerate(
        [("Code", "Type"), ("A", "Alpha"), ("B", "Beta")]
    ):
        baseline = bys[row] + 19
        text(pdf, bx0 + 10, baseline, left, bold=(row == 0))
        text(pdf, bx1 + 10, baseline, right, bold=(row == 0))

    # Grid C: caption box plus seven boxed digits, separated by a 2 pt gap
    # (the W-9 SSN/EIN field shape). The gap must not split the table.
    cx0, cx1 = 50.0, 330.0
    cap_top, cap_bottom = 220.0, 232.0
    cell_top, cell_bottom = 234.0, 256.0
    rect(pdf, cx0, cap_top, cx1 - cx0, cap_bottom - cap_top, stroke=True)
    text(pdf, cx0 + 8, cap_top + 9, "Reference number")
    cell_w = (cx1 - cx0) / 7.0
    for index in range(7):
        x0 = cx0 + index * cell_w
        rect(pdf, x0, cell_top, cell_w, cell_bottom - cell_top, stroke=True)
        text(pdf, x0 + cell_w / 2 - 3, cell_top + 15, str(index + 1))

    # Grid D: table with a vertical (bottom-to-top) header label.
    dxs = [350.0, 420.0, 480.0, 560.0]
    dys = [220.0, 260.0, 300.0]
    for y in dys:
        line(pdf, dxs[0], y, dxs[-1], y)
    for x in dxs:
        line(pdf, x, dys[0], x, dys[-1])
    pdf.saveState()
    pdf.translate(360.0, PAGE_H - (dys[0] + 26.0))
    pdf.rotate(90)
    pdf.setFont("Helvetica-Bold", 9)
    pdf.drawString(0, 0, "Metric")
    pdf.restoreState()
    text(pdf, 430, 243, "2025", bold=True)
    text(pdf, 495, 243, "2026", bold=True)
    text(pdf, 360, 282, "Revenue")
    text(pdf, 430, 282, "10")
    text(pdf, 495, 282, "12")

    # Checkbox squares (not a table: each is a single empty stroked frame).
    for index in range(3):
        rect(pdf, 50 + index * 22, 320, 9, 9, stroke=True)

    # Single-cell bordered frame around short text (not a table).
    rect(pdf, 350, 330, 180, 30, stroke=True)
    text(pdf, 362, 349, "Approved by finance")

    # Body paragraph below the forms.
    for index, value in enumerate(
        [
            "Submit the signed form to the finance office before the closing date.",
            "Keep a copy of the reference number for your records.",
        ]
    ):
        text(pdf, 50, 390 + index * 16, value, size=11)

    pdf.showPage()
    pdf.save()


def make_borderless_table() -> None:
    path = FIXTURES / "borderless_table.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    text(pdf, 50, 60, "Quarterly sales by region", size=13, bold=True)
    text(pdf, 50, 80, "Amounts are reported in millions of euros.", size=10)

    columns = [70.0, 250.0, 345.0, 440.0, 535.0]
    header = ["Region", "Q1", "Q2", "Q3", "Q4"]
    rows = [
        ["EMEA", "12.4", "14.1", "15.0", "16.2"],
        ["APAC", "9.1", "10.4", "11.2", "12.0"],
        ["Americas", "17.3", "18.0", "18.5", "19.1"],
        ["Total", "38.8", "42.5", "44.7", "47.3"],
    ]
    top = 120.0
    step = 18.0
    pdf.setFont("Helvetica-Bold", 10)
    for x, value in zip(columns, header):
        if value == "Region":
            pdf.drawString(x, PAGE_H - top, value)
        else:
            pdf.drawRightString(x, PAGE_H - top, value)
    pdf.setFont("Helvetica", 10)
    for row_index, row in enumerate(rows):
        baseline = top + (row_index + 1) * step
        pdf.drawString(columns[0], PAGE_H - baseline, row[0])
        for x, value in zip(columns[1:], row[1:]):
            pdf.drawRightString(x, PAGE_H - baseline, value)

    for index, value in enumerate(
        [
            "Figures are unaudited and may differ from the final annual report.",
            "Contact the regional controller for a reconciliation of the totals.",
        ]
    ):
        pdf.drawString(50, PAGE_H - (260 + index * 15), value)
    pdf.showPage()
    pdf.save()


def make_prose_no_tables() -> None:
    path = FIXTURES / "prose_no_tables.pdf"
    pdf = canvas.Canvas(str(path), pagesize=(PAGE_W, PAGE_H))
    text(pdf, 50, 62, "ACME Research Institute", size=15, bold=True)
    # Letterhead rules: two horizontal lines, no vertical borders.
    line(pdf, 50, 75, 545, 75, width=1.0)
    line(pdf, 50, 80, 545, 80, width=0.5)
    text(pdf, 50, 120, "Annual summary", size=12, bold=True)
    # Underline beneath the heading (single short rule).
    line(pdf, 50, 126, 175, 126, width=0.5)

    prose = [
        "All human beings are born free and equal in dignity and rights. They",
        "are endowed with reason and conscience and should act towards one",
        "another in a spirit of brotherhood. Everyone is entitled to all the",
        "rights and freedoms set forth in this declaration, without distinction",
        "of any kind, such as race, colour, sex, language, religion, political",
        "or other opinion, national or social origin, property, birth or other",
        "status. Furthermore, no distinction shall be made on the basis of the",
        "political, jurisdictional or international status of the country or",
        "territory to which a person belongs, whether it be independent, trust,",
        "non-self-governing or under any other limitation of sovereignty.",
    ]
    for index, value in enumerate(prose):
        y = 160 + index * 14
        text(pdf, 50, y, value, size=9.5)
        text(pdf, 315, y, value.replace("rights", "duties"), size=9.5)

    # Single bordered note frame containing one short label.
    rect(pdf, 50, 340, 210, 40, stroke=True)
    text(pdf, 62, 364, "Draft for internal review")

    # A filled panel that is not a cell boundary.
    rect(pdf, 50, 410, 210, 50, fill=True, color=(0.92, 0.93, 0.95))
    text(pdf, 62, 438, "Summary panel")
    pdf.showPage()
    pdf.save()


def main() -> None:
    FIXTURES.mkdir(parents=True, exist_ok=True)
    make_form_grid()
    make_borderless_table()
    make_prose_no_tables()
    print("wrote form_grid.pdf, borderless_table.pdf, prose_no_tables.pdf")


if __name__ == "__main__":
    main()
