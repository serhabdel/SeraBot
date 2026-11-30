#!/usr/bin/env python3
"""Deterministic JSON-spec to styled PDF builder powered by ReportLab."""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import sys
from typing import Any
from xml.sax.saxutils import escape

from reportlab.graphics.charts.barcharts import VerticalBarChart
from reportlab.graphics.charts.lineplots import LinePlot
from reportlab.graphics.shapes import Drawing, String
from reportlab.graphics.widgets.markers import makeMarker
from reportlab.lib import colors
from reportlab.lib.enums import TA_CENTER, TA_LEFT
from reportlab.lib.pagesizes import A4, LETTER, landscape
from reportlab.lib.styles import ParagraphStyle, getSampleStyleSheet
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.pdfgen import canvas
from reportlab.platypus import (
    HRFlowable,
    Image as RLImage,
    PageBreak,
    Paragraph,
    SimpleDocTemplate,
    Spacer,
    Table,
    TableStyle,
)
from PIL import Image as PILImage

PILImage.MAX_IMAGE_PIXELS = 40_000_000


BOLD_RE = re.compile(r"\*\*(.+?)\*\*")
ITALIC_RE = re.compile(r"(?<!\*)\*(?!\*)(.+?)(?<!\*)\*(?!\*)")

PALETTE = [
    "#1E3A5F",
    "#2E6F95",
    "#D97706",
    "#059669",
    "#7C3AED",
    "#DC2626",
]


def safe_hex_color(value: Any, default: str = "#1E3A5F") -> colors.Color:
    if isinstance(value, str) and re.fullmatch(r"#[0-9A-Fa-f]{6}", value.strip()):
        return colors.HexColor(value.strip())
    return colors.HexColor(default)


def format_inline_markup(text: Any) -> str:
    """Escape XML first, then convert **bold** and *italic* safely."""
    raw = "" if text is None else str(text)
    escaped = escape(raw)
    escaped = BOLD_RE.sub(r"<b>\1</b>", escaped)
    escaped = ITALIC_RE.sub(r"<i>\1</i>", escaped)
    escaped = escaped.replace("\n", "<br/>")
    return escaped


def clamp_float(value: Any, lo: float, hi: float, default: float) -> float:
    try:
        v = float(value)
        if not math.isfinite(v):
            return default
        return max(lo, min(hi, v))
    except (TypeError, ValueError):
        return default


_FONT_FAMILIES: tuple[tuple[str, str, str, str], ...] = (
    (
        "DejaVuSans.ttf",
        "DejaVuSans-Bold.ttf",
        "DejaVuSans-Oblique.ttf",
        "DejaVuSans-BoldOblique.ttf",
    ),
    (
        "NotoSans-Regular.ttf",
        "NotoSans-Bold.ttf",
        "NotoSans-Italic.ttf",
        "NotoSans-BoldItalic.ttf",
    ),
    (
        "LiberationSans-Regular.ttf",
        "LiberationSans-Bold.ttf",
        "LiberationSans-Italic.ttf",
        "LiberationSans-BoldItalic.ttf",
    ),
    (
        "Arial.ttf",
        "Arial Bold.ttf",
        "Arial Italic.ttf",
        "Arial Bold Italic.ttf",
    ),
    (
        "arial.ttf",
        "arialbd.ttf",
        "ariali.ttf",
        "arialbi.ttf",
    ),
    (
        "segoeui.ttf",
        "segoeuib.ttf",
        "segoeuii.ttf",
        "segoeuiz.ttf",
    ),
)


def _default_font_dirs() -> list[str]:
    dirs = [
        "/usr/share/fonts/truetype/dejavu",
        "/usr/share/fonts/truetype/noto",
        "/usr/share/fonts/truetype/liberation",
        "/usr/share/fonts/TTF",
        "/usr/share/fonts/noto",
        "/usr/local/share/fonts",
        "/Library/Fonts",
        "/System/Library/Fonts",
        "/System/Library/Fonts/Supplemental",
        os.path.expanduser("~/Library/Fonts"),
    ]
    windir = os.environ.get("WINDIR") or r"C:\Windows"
    dirs.append(os.path.join(windir, "Fonts"))
    return dirs


def register_unicode_fonts(
    search_dirs: list[str] | None = None,
) -> tuple[str, str, str]:
    """Discover and register a Unicode TTF family, falling back to Helvetica."""
    dirs = _default_font_dirs() if search_dirs is None else search_dirs
    for reg_file, bold_file, ital_file, bi_file in _FONT_FAMILIES:
        for base_dir in dirs:
            reg_path = os.path.join(base_dir, reg_file)
            if not os.path.isfile(reg_path):
                continue
            try:
                pdfmetrics.registerFont(TTFont("SBUnicode", reg_path))
                bold_name = "SBUnicode"
                bold_path = os.path.join(base_dir, bold_file)
                if os.path.isfile(bold_path):
                    pdfmetrics.registerFont(TTFont("SBUnicode-Bold", bold_path))
                    bold_name = "SBUnicode-Bold"

                ital_name = "SBUnicode"
                ital_path = os.path.join(base_dir, ital_file)
                if os.path.isfile(ital_path):
                    pdfmetrics.registerFont(TTFont("SBUnicode-Italic", ital_path))
                    ital_name = "SBUnicode-Italic"

                bi_name = bold_name
                bi_path = os.path.join(base_dir, bi_file)
                if os.path.isfile(bi_path):
                    pdfmetrics.registerFont(TTFont("SBUnicode-BoldItalic", bi_path))
                    bi_name = "SBUnicode-BoldItalic"

                pdfmetrics.registerFontFamily(
                    "SBUnicode",
                    normal="SBUnicode",
                    bold=bold_name,
                    italic=ital_name,
                    boldItalic=bi_name,
                )
                return ("SBUnicode", bold_name, ital_name)
            except Exception:
                continue
    return ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique")


class NumberedCanvas(canvas.Canvas):
    """Two-pass canvas supporting {page} / {total} headers, footers, and watermarks."""

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        self._meta = kwargs.pop("sb_meta", {})
        super().__init__(*args, **kwargs)
        self._saved_page_states: list[dict[str, Any]] = []

    def showPage(self) -> None:
        self._saved_page_states.append(dict(self.__dict__))
        self._startPage()

    def save(self) -> None:
        total = len(self._saved_page_states)
        for idx, state in enumerate(self._saved_page_states, start=1):
            self.__dict__.update(state)
            self._draw_chrome(idx, total)
            super().showPage()
        super().save()

    def _draw_chrome(self, page_num: int, total_pages: int) -> None:
        has_cover = bool(self._meta.get("has_cover"))
        if has_cover and page_num == 1:
            return

        width, height = self._pagesize
        margin_l = self._meta.get("margin_l", 54.0)
        margin_r = self._meta.get("margin_r", 54.0)
        title = str(self._meta.get("title") or "")
        header_tpl = self._meta.get("header")
        footer_tpl = self._meta.get("footer")
        page_numbers = self._meta.get("page_numbers", True)
        watermark = self._meta.get("watermark")

        self.saveState()

        font_regular = self._meta.get("font_regular", "Helvetica")
        font_bold = self._meta.get("font_bold", "Helvetica-Bold")

        if watermark:
            self.saveState()
            self.setFillColor(colors.Color(0.55, 0.55, 0.55, alpha=0.18))
            self.setFont(font_bold, 48)
            self.translate(width / 2.0, height / 2.0)
            self.rotate(45)
            self.drawCentredString(0, 0, str(watermark)[:120])
            self.restoreState()

        def sub(tpl: str) -> str:
            return (
                tpl.replace("{page}", str(page_num))
                .replace("{total}", str(total_pages))
                .replace("{title}", title)
            )

        if header_tpl:
            self.setFont(font_regular, 8.5)
            self.setFillColor(colors.HexColor("#64748B"))
            self.drawString(margin_l, height - 28.0, sub(str(header_tpl))[:160])
            self.setStrokeColor(colors.HexColor("#E2E8F0"))
            self.setLineWidth(0.5)
            self.line(margin_l, height - 34.0, width - margin_r, height - 34.0)

        if footer_tpl or page_numbers:
            self.setStrokeColor(colors.HexColor("#E2E8F0"))
            self.setLineWidth(0.5)
            self.line(margin_l, 34.0, width - margin_r, 34.0)
            self.setFont(font_regular, 8.5)
            self.setFillColor(colors.HexColor("#64748B"))
            if footer_tpl:
                self.drawString(margin_l, 20.0, sub(str(footer_tpl))[:160])
            if page_numbers:
                self.drawRightString(
                    width - margin_r, 20.0, f"Page {page_num} of {total_pages}"
                )

        self.restoreState()


def build_styles(
    accent: colors.Color,
    fonts: tuple[str, str, str] = ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique"),
) -> dict[str, ParagraphStyle]:
    font_regular, font_bold, font_italic = fonts
    base = getSampleStyleSheet()
    return {
        "cover_eyebrow": ParagraphStyle(
            "SBCoverEyebrow",
            parent=base["Normal"],
            fontName=font_bold,
            fontSize=10,
            leading=14,
            textColor=accent,
            spaceAfter=10,
        ),
        "cover_title": ParagraphStyle(
            "SBCoverTitle",
            parent=base["Title"],
            fontName=font_bold,
            fontSize=26,
            leading=32,
            textColor=colors.HexColor("#0F172A"),
            alignment=TA_LEFT,
            spaceAfter=12,
        ),
        "cover_subtitle": ParagraphStyle(
            "SBCoverSubtitle",
            parent=base["Normal"],
            fontName=font_regular,
            fontSize=13,
            leading=18,
            textColor=colors.HexColor("#475569"),
            spaceAfter=24,
        ),
        "h1": ParagraphStyle(
            "SBH1",
            parent=base["Heading1"],
            fontName=font_bold,
            fontSize=17,
            leading=22,
            textColor=accent,
            spaceBefore=14,
            spaceAfter=6,
            keepWithNext=True,
        ),
        "h2": ParagraphStyle(
            "SBH2",
            parent=base["Heading2"],
            fontName=font_bold,
            fontSize=13.5,
            leading=18,
            textColor=colors.HexColor("#1E293B"),
            spaceBefore=11,
            spaceAfter=4,
            keepWithNext=True,
        ),
        "h3": ParagraphStyle(
            "SBH3",
            parent=base["Heading3"],
            fontName=font_bold,
            fontSize=11,
            leading=15,
            textColor=colors.HexColor("#334155"),
            spaceBefore=8,
            spaceAfter=3,
            keepWithNext=True,
        ),
        "body": ParagraphStyle(
            "SBBody",
            parent=base["Normal"],
            fontName=font_regular,
            fontSize=10,
            leading=14.5,
            textColor=colors.HexColor("#1E293B"),
            spaceAfter=7,
        ),
        "bullet": ParagraphStyle(
            "SBBullet",
            parent=base["Normal"],
            fontName=font_regular,
            fontSize=10,
            leading=14.5,
            leftIndent=16,
            firstLineIndent=-10,
            textColor=colors.HexColor("#1E293B"),
            spaceAfter=4,
        ),
        "table_hdr": ParagraphStyle(
            "SBTableHdr",
            parent=base["Normal"],
            fontName=font_bold,
            fontSize=9,
            leading=12,
            textColor=colors.white,
        ),
        "table_cell": ParagraphStyle(
            "SBTableCell",
            parent=base["Normal"],
            fontName=font_regular,
            fontSize=9,
            leading=12,
            textColor=colors.HexColor("#1E293B"),
        ),
        "caption": ParagraphStyle(
            "SBCaption",
            parent=base["Normal"],
            fontName=font_italic,
            fontSize=8.5,
            leading=11,
            textColor=colors.HexColor("#64748B"),
            alignment=TA_CENTER,
            spaceBefore=3,
            spaceAfter=8,
        ),
        "kpi_val": ParagraphStyle(
            "SBKpiVal",
            parent=base["Normal"],
            fontName=font_bold,
            fontSize=16,
            leading=20,
            textColor=accent,
            alignment=TA_LEFT,
        ),
        "kpi_lbl": ParagraphStyle(
            "SBKpiLbl",
            parent=base["Normal"],
            fontName=font_regular,
            fontSize=8.5,
            leading=11,
            textColor=colors.HexColor("#64748B"),
            alignment=TA_LEFT,
        ),
    }


def _parse_chart_values(raw_values: Any) -> list[float]:
    vals: list[float] = []
    for v in raw_values or []:
        if isinstance(v, bool):
            raise ValueError(f"chart value must be numeric, got bool: {v!r}")
        try:
            fv = float(v)
        except (TypeError, ValueError) as exc:
            raise ValueError(f"chart value must be numeric, got {v!r}") from exc
        if not math.isfinite(fv):
            raise ValueError(f"chart value must be finite, got {v!r}")
        vals.append(fv)
    return vals


def make_bar_chart(
    block: dict[str, Any],
    content_w: float,
    accent: colors.Color,
    fonts: tuple[str, str, str] = ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique"),
) -> Drawing:
    font_regular, font_bold, _ = fonts
    width = min(content_w, 460.0)
    height = 190.0
    d = Drawing(width, height)
    title = block.get("title")
    if title:
        d.add(String(0, height - 14, str(title)[:90], fontName=font_bold, fontSize=10.5, fillColor=colors.HexColor("#0F172A")))

    categories = [str(c)[:24] for c in (block.get("categories") or [])]
    series = block.get("series") or []
    data = []
    for s in series[:6]:
        vals = _parse_chart_values(s.get("values"))
        if vals:
            data.append(vals)
    if not data:
        return d

    bc = VerticalBarChart()
    bc.x = 40
    bc.y = 28
    bc.width = width - 56
    bc.height = height - 56
    bc.data = data
    bc.categoryAxis.categoryNames = categories or [str(i + 1) for i in range(len(data[0]))]
    bc.categoryAxis.labels.fontName = font_regular
    bc.categoryAxis.labels.fontSize = 8
    bc.valueAxis.labels.fontName = font_regular
    bc.valueAxis.labels.fontSize = 8
    min_val = min(min(series_vals) for series_vals in data)
    if min_val >= 0:
        bc.valueAxis.valueMin = 0
    for i in range(len(data)):
        col = accent if i == 0 else colors.HexColor(PALETTE[i % len(PALETTE)])
        bc.bars[i].fillColor = col
        bc.bars[i].strokeColor = col
    d.add(bc)
    return d


def make_line_chart(
    block: dict[str, Any],
    content_w: float,
    accent: colors.Color,
    fonts: tuple[str, str, str] = ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique"),
) -> Drawing:
    font_regular, font_bold, _ = fonts
    width = min(content_w, 460.0)
    height = 190.0
    d = Drawing(width, height)
    title = block.get("title")
    if title:
        d.add(String(0, height - 14, str(title)[:90], fontName=font_bold, fontSize=10.5, fillColor=colors.HexColor("#0F172A")))

    series = block.get("series") or []
    data = []
    for s in series[:6]:
        vals = _parse_chart_values(s.get("values"))
        if vals:
            data.append([(float(idx), val) for idx, val in enumerate(vals)])
    if not data:
        return d

    lp = LinePlot()
    lp.x = 40
    lp.y = 28
    lp.width = width - 56
    lp.height = height - 56
    lp.data = data
    lp.xValueAxis.labels.fontName = font_regular
    lp.xValueAxis.labels.fontSize = 8
    lp.yValueAxis.labels.fontName = font_regular
    lp.yValueAxis.labels.fontSize = 8
    for i in range(len(data)):
        col = accent if i == 0 else colors.HexColor(PALETTE[i % len(PALETTE)])
        lp.lines[i].strokeColor = col
        lp.lines[i].strokeWidth = 2
        lp.lines[i].symbol = makeMarker("Circle")
    d.add(lp)
    return d


def build_pdf(spec: dict[str, Any], out_path: str, images_map: dict[str, str]) -> None:
    page_size_name = str(spec.get("page_size") or "a4").lower()
    base_size = LETTER if page_size_name == "letter" else A4
    if str(spec.get("orientation") or "portrait").lower() == "landscape":
        pagesize = landscape(base_size)
    else:
        pagesize = base_size

    margins = spec.get("margins_pt") or {}
    margin_t = clamp_float(margins.get("top"), 24.0, 144.0, 54.0)
    margin_r = clamp_float(margins.get("right"), 24.0, 144.0, 54.0)
    margin_b = clamp_float(margins.get("bottom"), 24.0, 144.0, 54.0)
    margin_l = clamp_float(margins.get("left"), 24.0, 144.0, 54.0)

    fonts = register_unicode_fonts()
    accent = safe_hex_color(spec.get("accent_color"))
    styles = build_styles(accent, fonts)

    page_w, _page_h = pagesize
    content_w = page_w - margin_l - margin_r
    story: list[Any] = []

    cover = spec.get("cover")
    has_cover = isinstance(cover, dict)
    if has_cover:
        story.append(Spacer(1, 56))
        if cover.get("eyebrow"):
            story.append(Paragraph(format_inline_markup(cover["eyebrow"]), styles["cover_eyebrow"]))
        cover_title = cover.get("title") or spec.get("title") or "Document"
        story.append(Paragraph(format_inline_markup(cover_title), styles["cover_title"]))
        if cover.get("subtitle") or spec.get("subtitle"):
            sub = cover.get("subtitle") or spec.get("subtitle")
            story.append(Paragraph(format_inline_markup(sub), styles["cover_subtitle"]))
        story.append(HRFlowable(width="100%", thickness=2, color=accent, spaceAfter=18))

        meta_rows = []
        for item in cover.get("metadata") or []:
            if isinstance(item, dict):
                lbl = format_inline_markup(item.get("label", ""))
                val = format_inline_markup(item.get("value", ""))
                meta_rows.append([
                    Paragraph(f"<b>{lbl}</b>", styles["table_cell"]),
                    Paragraph(val, styles["table_cell"]),
                ])
        if spec.get("author") and not any(
            isinstance(i, dict) and str(i.get("label", "")).lower() == "author"
            for i in (cover.get("metadata") or [])
        ):
            meta_rows.append([
                Paragraph("<b>Author</b>", styles["table_cell"]),
                Paragraph(format_inline_markup(spec["author"]), styles["table_cell"]),
            ])
        if spec.get("date") and not any(
            isinstance(i, dict) and str(i.get("label", "")).lower() == "date"
            for i in (cover.get("metadata") or [])
        ):
            meta_rows.append([
                Paragraph("<b>Date</b>", styles["table_cell"]),
                Paragraph(format_inline_markup(spec["date"]), styles["table_cell"]),
            ])
        if meta_rows:
            t = Table(meta_rows, colWidths=[120, content_w - 120])
            t.setStyle(TableStyle([
                ("VALIGN", (0, 0), (-1, -1), "TOP"),
                ("BOTTOMPADDING", (0, 0), (-1, -1), 6),
                ("TOPPADDING", (0, 0), (-1, -1), 6),
                ("LINEBELOW", (0, 0), (-1, -1), 0.5, colors.HexColor("#E2E8F0")),
            ]))
            story.append(t)
        story.append(PageBreak())

    for block in spec.get("blocks") or []:
        if not isinstance(block, dict):
            continue
        btype = str(block.get("type") or "").lower()

        if btype == "heading":
            level = int(block.get("level") or 1)
            style_key = "h1" if level <= 1 else ("h2" if level == 2 else "h3")
            story.append(Paragraph(format_inline_markup(block.get("text", "")), styles[style_key]))

        elif btype == "paragraph":
            story.append(Paragraph(format_inline_markup(block.get("text", "")), styles["body"]))

        elif btype == "bullets":
            for item in block.get("items") or []:
                story.append(Paragraph(f"&bull; {format_inline_markup(item)}", styles["bullet"]))
            story.append(Spacer(1, 4))

        elif btype == "numbered":
            for idx, item in enumerate(block.get("items") or [], start=1):
                story.append(Paragraph(f"{idx}. {format_inline_markup(item)}", styles["bullet"]))
            story.append(Spacer(1, 4))

        elif btype == "callout":
            tone = str(block.get("tone") or "info").lower()
            tone_map = {
                "info": ("#EFF6FF", "#2563EB"),
                "warning": ("#FFFBEB", "#D97706"),
                "success": ("#ECFDF5", "#059669"),
                "neutral": ("#F8FAFC", "#64748B"),
            }
            bg_hex, border_hex = tone_map.get(tone, tone_map["info"])
            parts = []
            if block.get("title"):
                parts.append(f"<b>{format_inline_markup(block['title'])}</b><br/>")
            parts.append(format_inline_markup(block.get("text", "")))
            p = Paragraph("".join(parts), styles["body"])
            t = Table([[p]], colWidths=[content_w])
            t.setStyle(TableStyle([
                ("BACKGROUND", (0, 0), (-1, -1), colors.HexColor(bg_hex)),
                ("LINEBEFORE", (0, 0), (0, -1), 3, colors.HexColor(border_hex)),
                ("LEFTPADDING", (0, 0), (-1, -1), 12),
                ("RIGHTPADDING", (0, 0), (-1, -1), 12),
                ("TOPPADDING", (0, 0), (-1, -1), 8),
                ("BOTTOMPADDING", (0, 0), (-1, -1), 8),
            ]))
            story.append(Spacer(1, 4))
            story.append(t)
            story.append(Spacer(1, 8))

        elif btype == "kpi_row":
            items = [i for i in (block.get("items") or []) if isinstance(i, dict)][:5]
            if items:
                col_w = content_w / len(items)
                row_cells = []
                for item in items:
                    cell_parts = [
                        Paragraph(format_inline_markup(item.get("label", "")), styles["kpi_lbl"]),
                        Paragraph(format_inline_markup(item.get("value", "")), styles["kpi_val"]),
                    ]
                    if item.get("delta"):
                        cell_parts.append(
                            Paragraph(format_inline_markup(item["delta"]), styles["kpi_lbl"])
                        )
                    row_cells.append(cell_parts)
                t = Table([row_cells], colWidths=[col_w] * len(items))
                t.setStyle(TableStyle([
                    ("BACKGROUND", (0, 0), (-1, -1), colors.HexColor("#F8FAFC")),
                    ("BOX", (0, 0), (-1, -1), 0.6, colors.HexColor("#CBD5E1")),
                    ("INNERGRID", (0, 0), (-1, -1), 0.6, colors.HexColor("#CBD5E1")),
                    ("VALIGN", (0, 0), (-1, -1), "TOP"),
                    ("LEFTPADDING", (0, 0), (-1, -1), 10),
                    ("RIGHTPADDING", (0, 0), (-1, -1), 10),
                    ("TOPPADDING", (0, 0), (-1, -1), 8),
                    ("BOTTOMPADDING", (0, 0), (-1, -1), 8),
                ]))
                story.append(Spacer(1, 4))
                story.append(t)
                story.append(Spacer(1, 8))

        elif btype == "table":
            headers = block.get("headers") or []
            rows = block.get("rows") or []
            ncols = max([len(headers)] + [len(r) for r in rows if isinstance(r, list)] + [1])
            table_data = []
            if headers:
                padded = list(headers) + [""] * (ncols - len(headers))
                table_data.append([
                    Paragraph(format_inline_markup(c), styles["table_hdr"]) for c in padded[:ncols]
                ])
            for row in rows:
                if not isinstance(row, list):
                    continue
                padded = list(row) + [""] * (ncols - len(row))
                table_data.append([
                    Paragraph(format_inline_markup(c), styles["table_cell"]) for c in padded[:ncols]
                ])
            if table_data:
                raw_widths = block.get("col_widths")
                if isinstance(raw_widths, list) and len(raw_widths) == ncols:
                    total_w = sum(max(1.0, float(x)) for x in raw_widths)
                    col_widths = [content_w * (max(1.0, float(x)) / total_w) for x in raw_widths]
                else:
                    col_widths = [content_w / ncols] * ncols
                t = Table(
                    table_data,
                    colWidths=col_widths,
                    repeatRows=1 if headers else 0,
                )
                ts = [
                    ("VALIGN", (0, 0), (-1, -1), "TOP"),
                    ("GRID", (0, 0), (-1, -1), 0.4, colors.HexColor("#CBD5E1")),
                    ("LEFTPADDING", (0, 0), (-1, -1), 6),
                    ("RIGHTPADDING", (0, 0), (-1, -1), 6),
                    ("TOPPADDING", (0, 0), (-1, -1), 5),
                    ("BOTTOMPADDING", (0, 0), (-1, -1), 5),
                ]
                if headers:
                    ts.append(("BACKGROUND", (0, 0), (-1, 0), accent))
                    start_row = 1
                else:
                    start_row = 0
                for r_idx in range(start_row, len(table_data)):
                    if (r_idx - start_row) % 2 == 1:
                        ts.append(("BACKGROUND", (0, r_idx), (-1, r_idx), colors.HexColor("#F8FAFC")))
                t.setStyle(TableStyle(ts))
                story.append(Spacer(1, 4))
                story.append(t)
                story.append(Spacer(1, 8))

        elif btype == "bar_chart":
            story.append(Spacer(1, 4))
            story.append(make_bar_chart(block, content_w, accent, fonts))
            story.append(Spacer(1, 8))

        elif btype == "line_chart":
            story.append(Spacer(1, 4))
            story.append(make_line_chart(block, content_w, accent, fonts))
            story.append(Spacer(1, 8))

        elif btype == "image":
            art_hash = str(block.get("artifact") or "").strip()
            img_path = images_map.get(art_hash)
            if not img_path or not os.path.isfile(img_path):
                raise ValueError(f"image artifact '{art_hash}' not in --images-map")
            with PILImage.open(img_path) as im:
                iw, ih = im.size
            target_w = clamp_float(block.get("width_pt"), 40.0, content_w, min(content_w, 360.0))
            aspect = (ih / iw) if iw > 0 else 1.0
            target_h = target_w * aspect
            if target_h > 420.0:
                target_h = 420.0
                target_w = target_h / aspect if aspect > 0 else target_w
            story.append(Spacer(1, 4))
            story.append(RLImage(img_path, width=target_w, height=target_h))
            if block.get("caption"):
                story.append(Paragraph(format_inline_markup(block["caption"]), styles["caption"]))
            else:
                story.append(Spacer(1, 6))

        elif btype == "divider":
            story.append(HRFlowable(width="100%", thickness=0.8, color=colors.HexColor("#CBD5E1"), spaceBefore=6, spaceAfter=8))

        elif btype == "spacer":
            h = clamp_float(block.get("height_pt"), 2.0, 200.0, 12.0)
            story.append(Spacer(1, h))

        elif btype == "page_break":
            story.append(PageBreak())

    if not story:
        story.append(Paragraph("", styles["body"]))

    doc = SimpleDocTemplate(
        out_path,
        pagesize=pagesize,
        topMargin=margin_t,
        rightMargin=margin_r,
        bottomMargin=margin_b,
        leftMargin=margin_l,
        title=str(spec.get("title") or ""),
        author=str(spec.get("author") or ""),
    )

    sb_meta = {
        "has_cover": has_cover,
        "margin_l": margin_l,
        "margin_r": margin_r,
        "title": spec.get("title") or "",
        "header": spec.get("header"),
        "footer": spec.get("footer"),
        "page_numbers": spec.get("page_numbers", True),
        "watermark": spec.get("watermark"),
        "font_regular": fonts[0],
        "font_bold": fonts[1],
    }

    doc.build(
        story,
        canvasmaker=lambda *a, **kw: NumberedCanvas(*a, sb_meta=sb_meta, **kw),
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Build a styled PDF from a JSON spec")
    parser.add_argument("--spec", required=True, help="Path to JSON spec file")
    parser.add_argument("--out", required=True, help="Path to output PDF")
    parser.add_argument("--images-map", default=None, help="Optional JSON map of artifact_hash -> local image path")
    args = parser.parse_args()

    with open(args.spec, "r", encoding="utf-8") as fh:
        spec = json.load(fh)
    if not isinstance(spec, dict):
        raise ValueError("spec must be a JSON object")

    images_map: dict[str, str] = {}
    if args.images_map:
        with open(args.images_map, "r", encoding="utf-8") as fh:
            raw_map = json.load(fh)
        if not isinstance(raw_map, dict):
            raise ValueError("images-map must be a JSON object")
        for k, v in raw_map.items():
            images_map[str(k)] = str(v)

    build_pdf(spec, args.out, images_map)
    return 0


if __name__ == "__main__":
    sys.exit(main())
