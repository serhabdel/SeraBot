from __future__ import annotations

import math
import sys
from pathlib import Path

import pytest
from PIL import Image as PILImage
from reportlab.graphics.charts.barcharts import VerticalBarChart
from reportlab.lib import colors

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import build_pdf  # noqa: E402


def test_pil_max_image_pixels_bounded() -> None:
    assert PILImage.MAX_IMAGE_PIXELS == 40_000_000


def test_bar_chart_allows_negative_values() -> None:
    drawing = build_pdf.make_bar_chart(
        {
            "title": "Variance",
            "categories": ["Q1", "Q2", "Q3"],
            "series": [{"values": [-12.5, 8.0, -3.2]}],
        },
        400.0,
        colors.HexColor("#1E3A5F"),
    )
    charts = [c for c in drawing.contents if isinstance(c, VerticalBarChart)]
    assert len(charts) == 1
    assert charts[0].valueAxis.valueMin != 0


def test_bar_chart_nonnegative_sets_value_min_zero() -> None:
    drawing = build_pdf.make_bar_chart(
        {
            "categories": ["A", "B"],
            "series": [{"values": [5, 10]}],
        },
        400.0,
        colors.HexColor("#1E3A5F"),
    )
    charts = [c for c in drawing.contents if isinstance(c, VerticalBarChart)]
    assert len(charts) == 1
    assert charts[0].valueAxis.valueMin == 0


@pytest.mark.parametrize(
    "bad_val",
    ["not-a-number", None, True, float("nan"), float("inf"), float("-inf")],
)
def test_chart_rejects_non_finite_or_non_numeric(bad_val: object) -> None:
    accent = colors.HexColor("#1E3A5F")
    with pytest.raises(ValueError):
        build_pdf.make_bar_chart(
            {"series": [{"values": [1.0, bad_val]}]},
            400.0,
            accent,
        )
    with pytest.raises(ValueError):
        build_pdf.make_line_chart(
            {"series": [{"values": [1.0, bad_val]}]},
            400.0,
            accent,
        )


def test_register_unicode_fonts_fallback_to_helvetica(tmp_path: Path) -> None:
    fonts = build_pdf.register_unicode_fonts(search_dirs=[str(tmp_path)])
    assert fonts == ("Helvetica", "Helvetica-Bold", "Helvetica-Oblique")


def test_register_unicode_fonts_discovers_system_ttf() -> None:
    fonts = build_pdf.register_unicode_fonts()
    dejavu = Path("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf")
    if dejavu.is_file():
        assert fonts[0] == "SBUnicode"
    else:
        assert fonts[0] in ("SBUnicode", "Helvetica")


def test_build_pdf_end_to_end_with_unicode_and_charts(tmp_path: Path) -> None:
    img_path = tmp_path / "sample.png"
    PILImage.new("RGB", (120, 80), color=(30, 58, 95)).save(img_path)

    out_pdf = tmp_path / "out.pdf"
    spec = {
        "title": "Rapport Financier — Résumé",
        "author": "SeraBot",
        "date": "2026-11-30",
        "header": "{title}",
        "footer": "Confidential",
        "watermark": "DRAFT",
        "cover": {
            "eyebrow": "Q4",
            "title": "Rapport d'activité",
            "subtitle": "Évaluation et métriques",
        },
        "blocks": [
            {"type": "heading", "level": 1, "text": "Résumé exécutif"},
            {
                "type": "paragraph",
                "text": "Texte avec **gras**, *italique*, accents (éàùç) et العربية.",
            },
            {"type": "bullets", "items": ["Point un", "Point deux"]},
            {"type": "callout", "tone": "info", "title": "Note", "text": "Détails."},
            {
                "type": "kpi_row",
                "items": [{"label": "Revenu", "value": "120k", "delta": "+12%"}],
            },
            {
                "type": "table",
                "headers": ["Mois", "Valeur"],
                "rows": [["Jan", "10"], ["Fév", "-5"]],
            },
            {
                "type": "bar_chart",
                "title": "Écarts",
                "categories": ["Jan", "Fév"],
                "series": [{"values": [10, -5]}],
            },
            {
                "type": "line_chart",
                "title": "Tendance",
                "series": [{"values": [1.0, 2.5, 2.0]}],
            },
            {"type": "image", "artifact": "img1", "caption": "Figure 1"},
        ],
    }

    build_pdf.build_pdf(spec, str(out_pdf), {"img1": str(img_path)})
    data = out_pdf.read_bytes()
    assert data.startswith(b"%PDF-")
    assert len(data) > 1000
