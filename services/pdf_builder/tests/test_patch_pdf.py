from pathlib import Path
import sys

from PIL import Image
from pypdf import PdfReader
from reportlab.pdfgen import canvas

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import patch_pdf as pp  # noqa: E402


def _make_sample_pdf(path: Path, lines: list[str]) -> None:
    c = canvas.Canvas(str(path), pagesize=(595, 842))
    c.setFont("Helvetica", 12)
    y = 760
    for line in lines:
        c.drawString(72, y, line)
        y -= 24
    c.showPage()
    c.save()


def test_inspect_boxes_and_patch_roundtrip(tmp_path: Path) -> None:
    src = tmp_path / "src.pdf"
    _make_sample_pdf(src, ["Invoice #1001", "Amount Due: $250.00", "Customer: Acme Corp"])

    extra = tmp_path / "extra.pdf"
    _make_sample_pdf(extra, ["Appendix Page"])

    img_path = tmp_path / "logo.png"
    Image.new("RGB", (64, 32), color=(20, 90, 180)).save(img_path)

    boxes = pp.inspect_boxes(str(src))
    assert boxes["page_count"] == 1
    assert len(boxes["pages"]) == 1
    texts = [ln["text"] for ln in boxes["pages"][0]["lines"]]
    assert any("Amount Due: $250.00" in t for t in texts)

    out = tmp_path / "out.pdf"
    summary = pp.patch_pdf(
        {
            "input_pdf": str(src),
            "output_pdf": str(out),
            "ops": [
                {
                    "op": "whiteout_and_write",
                    "page": 1,
                    "find_text": "$250.00",
                    "text": "Amount Due: $400.00",
                },
                {
                    "op": "add_text",
                    "page": 1,
                    "x": 72,
                    "y": 650,
                    "text": "Approved by Finance",
                },
                {
                    "op": "add_textbox",
                    "page": 1,
                    "rect": [72, 540, 300, 620],
                    "text": "Payment terms: Net 30 days.",
                    "fill_color": "#F5F7FA",
                },
                {
                    "op": "add_image",
                    "page": 1,
                    "image_path": str(img_path),
                    "rect": [420, 740, 520, 790],
                },
                {
                    "op": "insert_pages",
                    "insert_pdf": str(extra),
                    "at_page": 2,
                },
            ],
        }
    )

    assert summary["page_count"] == 2
    assert summary["overlays_merged"] == 1
    assert summary["pages_inserted"] == 1

    reader = PdfReader(str(out))
    assert len(reader.pages) == 2
    p1_text = reader.pages[0].extract_text() or ""
    assert "$400.00" in p1_text
    assert "Approved by Finance" in p1_text
    assert "Net 30 days" in p1_text
    p2_text = reader.pages[1].extract_text() or ""
    assert "Appendix Page" in p2_text
