#!/usr/bin/env python3
"""Patch existing PDFs with ReportLab overlays, pypdf merging, and pdfplumber box inspection."""

from __future__ import annotations

import io
import json
import sys
from pathlib import Path
from typing import Any

import pdfplumber
from pypdf import PdfReader, PdfWriter
from reportlab.lib import colors
from reportlab.lib.styles import ParagraphStyle
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas
from reportlab.platypus import Frame, Paragraph


ALLOWED_FONTS = {
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-Oblique",
    "Helvetica-BoldOblique",
    "Times-Roman",
    "Times-Bold",
    "Times-Italic",
    "Times-BoldItalic",
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
}


def _font(name: str | None) -> str:
    if name and name in ALLOWED_FONTS:
        return name
    return "Helvetica"


def _color(hex_str: str | None, default: str = "#000000") -> colors.Color:
    raw = (hex_str or default).strip()
    try:
        return colors.HexColor(raw)
    except Exception:
        return colors.HexColor(default)


def _xml_escape(text: str) -> str:
    return (
        text.replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
    )


def inspect_boxes(input_pdf: str, max_pages: int = 20) -> dict[str, Any]:
    pages_out: list[dict[str, Any]] = []
    with pdfplumber.open(input_pdf) as pdf:
        total = len(pdf.pages)
        for idx, page in enumerate(pdf.pages[:max_pages], start=1):
            h = float(page.height)
            w = float(page.width)
            lines_out: list[dict[str, Any]] = []
            try:
                lines = page.extract_text_lines(layout=False, strip=True, return_chars=False)
            except Exception:
                lines = []
            for ln in lines:
                txt = (ln.get("text") or "").strip()
                if not txt:
                    continue
                x0 = round(float(ln["x0"]), 2)
                x1 = round(float(ln["x1"]), 2)
                y0 = round(h - float(ln["bottom"]), 2)
                y1 = round(h - float(ln["top"]), 2)
                lines_out.append(
                    {
                        "text": txt,
                        "x0": x0,
                        "y0": y0,
                        "x1": x1,
                        "y1": y1,
                    }
                )
            pages_out.append(
                {
                    "page": idx,
                    "width": round(w, 2),
                    "height": round(h, 2),
                    "lines": lines_out,
                }
            )
    return {
        "page_count": total,
        "pages": pages_out,
    }


def _find_text_rect(
    pdf_path: str,
    page_num: int,
    needle: str,
    occurrence: int = 1,
) -> tuple[float, float, float, float]:
    if not needle:
        raise ValueError("find_text must be non-empty")
    with pdfplumber.open(pdf_path) as pdf:
        if page_num < 1 or page_num > len(pdf.pages):
            raise ValueError(f"page {page_num} out of range (1..={len(pdf.pages)})")
        page = pdf.pages[page_num - 1]
        h = float(page.height)
        matches: list[tuple[float, float, float, float]] = []
        try:
            lines = page.extract_text_lines(layout=False, strip=True, return_chars=False)
        except Exception:
            lines = []
        for ln in lines:
            txt = ln.get("text") or ""
            if needle in txt:
                matches.append(
                    (
                        float(ln["x0"]),
                        h - float(ln["bottom"]),
                        float(ln["x1"]),
                        h - float(ln["top"]),
                    )
                )
        if not matches:
            # Fallback to word-level search
            words = page.extract_words() or []
            for w in words:
                if needle in (w.get("text") or ""):
                    matches.append(
                        (
                            float(w["x0"]),
                            h - float(w["bottom"]),
                            float(w["x1"]),
                            h - float(w["top"]),
                        )
                    )
        if not matches:
            raise ValueError(f"text {needle!r} not found on page {page_num}")
        idx = max(1, occurrence) - 1
        if idx >= len(matches):
            raise ValueError(
                f"occurrence {occurrence} of {needle!r} not found on page {page_num} (found {len(matches)})"
            )
        return matches[idx]


def _draw_overlay_for_page(
    width: float,
    height: float,
    ops: list[dict[str, Any]],
    input_pdf: str,
    page_num: int,
) -> bytes:
    buf = io.BytesIO()
    c = canvas.Canvas(buf, pagesize=(width, height))
    for op in ops:
        kind = op["op"]
        if kind == "whiteout_and_write":
            rect = op.get("rect")
            if rect is not None:
                x0, y0, x1, y1 = [float(v) for v in rect]
            else:
                x0, y0, x1, y1 = _find_text_rect(
                    input_pdf,
                    page_num,
                    str(op.get("find_text") or ""),
                    int(op.get("occurrence") or 1),
                )
            pad = float(op.get("padding", 1.5))
            c.saveState()
            c.setFillColor(_color(op.get("fill_color"), "#FFFFFF"))
            c.setStrokeColor(_color(op.get("fill_color"), "#FFFFFF"))
            c.rect(
                x0 - pad,
                y0 - pad,
                max(1.0, (x1 - x0) + 2 * pad),
                max(1.0, (y1 - y0) + 2 * pad),
                stroke=0,
                fill=1,
            )
            font = _font(op.get("font_name"))
            box_h = max(6.0, y1 - y0)
            size = float(op.get("font_size") or min(12.0, max(7.0, box_h * 0.85)))
            c.setFillColor(_color(op.get("color"), "#000000"))
            c.setFont(font, size)
            c.drawString(x0, y0 + max(0.0, (box_h - size) * 0.2), str(op.get("text") or ""))
            c.restoreState()

        elif kind == "add_text":
            c.saveState()
            font = _font(op.get("font_name"))
            size = float(op.get("font_size") or 10.0)
            c.setFillColor(_color(op.get("color"), "#000000"))
            c.setFont(font, size)
            c.drawString(float(op["x"]), float(op["y"]), str(op.get("text") or ""))
            c.restoreState()

        elif kind == "add_textbox":
            x0, y0, x1, y1 = [float(v) for v in op["rect"]]
            w = max(10.0, x1 - x0)
            h = max(10.0, y1 - y0)
            c.saveState()
            if op.get("fill_color"):
                c.setFillColor(_color(op.get("fill_color"), "#FFFFFF"))
                c.rect(x0, y0, w, h, stroke=0, fill=1)
            font = _font(op.get("font_name"))
            size = float(op.get("font_size") or 10.0)
            style = ParagraphStyle(
                "patch_box",
                fontName=font,
                fontSize=size,
                leading=size * 1.25,
                textColor=_color(op.get("color"), "#000000"),
            )
            para = Paragraph(_xml_escape(str(op.get("text") or "")).replace("\n", "<br/>"), style)
            frame = Frame(x0, y0, w, h, leftPadding=2, rightPadding=2, topPadding=2, bottomPadding=2, showBoundary=0)
            frame.addFromList([para], c)
            c.restoreState()

        elif kind == "add_image":
            x0, y0, x1, y1 = [float(v) for v in op["rect"]]
            w = max(1.0, x1 - x0)
            h = max(1.0, y1 - y0)
            preserve = bool(op.get("preserve_aspect", True))
            img = ImageReader(str(op["image_path"]))
            c.saveState()
            c.drawImage(
                img,
                x0,
                y0,
                width=w,
                height=h,
                preserveAspectRatio=preserve,
                mask="auto",
            )
            c.restoreState()

    c.showPage()
    c.save()
    return buf.getvalue()


def patch_pdf(spec: dict[str, Any]) -> dict[str, Any]:
    input_pdf = str(spec["input_pdf"])
    output_pdf = str(spec["output_pdf"])
    ops = list(spec.get("ops") or [])

    reader = PdfReader(input_pdf)
    num_pages = len(reader.pages)
    if num_pages == 0:
        raise ValueError("input PDF has 0 pages")

    by_page: dict[int, list[dict[str, Any]]] = {}
    insert_ops: list[dict[str, Any]] = []
    for op in ops:
        kind = op.get("op")
        if kind == "insert_pages":
            insert_ops.append(op)
        elif kind in ("whiteout_and_write", "add_text", "add_textbox", "add_image"):
            p = int(op["page"])
            if p < 1 or p > num_pages:
                raise ValueError(f"page {p} out of range (1..={num_pages})")
            by_page.setdefault(p, []).append(op)
        else:
            raise ValueError(f"unsupported op: {kind}")

    writer = PdfWriter()
    overlays_merged = 0
    for idx, page in enumerate(reader.pages, start=1):
        page_ops = by_page.get(idx)
        if page_ops:
            w = float(page.mediabox.width)
            h = float(page.mediabox.height)
            overlay_bytes = _draw_overlay_for_page(w, h, page_ops, input_pdf, idx)
            overlay_reader = PdfReader(io.BytesIO(overlay_bytes))
            page.merge_page(overlay_reader.pages[0])
            overlays_merged += 1
        writer.add_page(page)

    pages_inserted = 0
    for op in insert_ops:
        ins_reader = PdfReader(str(op["insert_pdf"]))
        sel = op.get("pages")
        if sel:
            chosen = []
            for p in sel:
                pi = int(p)
                if pi < 1 or pi > len(ins_reader.pages):
                    raise ValueError(f"insert_pages page {pi} out of range")
                chosen.append(ins_reader.pages[pi - 1])
        else:
            chosen = list(ins_reader.pages)

        at_page = op.get("at_page")
        if at_page is None:
            for p in chosen:
                writer.add_page(p)
                pages_inserted += 1
        else:
            pos = max(0, min(len(writer.pages), int(at_page) - 1))
            for offset, p in enumerate(chosen):
                writer.insert_page(p, index=pos + offset)
                pages_inserted += 1

    Path(output_pdf).parent.mkdir(parents=True, exist_ok=True)
    with open(output_pdf, "wb") as f:
        writer.write(f)

    return {
        "page_count": len(writer.pages),
        "ops_applied": len(ops),
        "overlays_merged": overlays_merged,
        "pages_inserted": pages_inserted,
    }


def main(argv: list[str]) -> int:
    if len(argv) < 3:
        sys.stderr.write("Usage: patch_pdf.py <inspect_boxes|patch> <input_or_spec.json> [max_pages]\n")
        return 2
    cmd = argv[1]
    if cmd == "inspect_boxes":
        max_pages = int(argv[3]) if len(argv) > 3 else 20
        res = inspect_boxes(argv[2], max_pages=max_pages)
        print(json.dumps(res))
        return 0
    if cmd == "patch":
        with open(argv[2], "r", encoding="utf-8") as f:
            spec = json.load(f)
        res = patch_pdf(spec)
        print(json.dumps(res))
        return 0
    sys.stderr.write(f"Unknown command: {cmd}\n")
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
