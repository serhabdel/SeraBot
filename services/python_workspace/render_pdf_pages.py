"""Rasterize vector or scanned PDF pages into clean PNG/JPG images using pypdfium2."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import pypdfium2 as pdfium
from PIL import Image


def render_pdf(
    pdf_path: Path,
    out_dir: Path,
    fmt: str = "jpg",
    dpi: int = 150,
    max_pages: int = 30,
) -> list[dict[str, object]]:
    out_dir.mkdir(parents=True, exist_ok=True)
    dpi_clamped = max(72, min(300, int(dpi)))
    max_clamped = max(1, min(30, int(max_pages)))
    scale = dpi_clamped / 72.0
    fmt_lower = fmt.lower().strip()
    if fmt_lower not in ("png", "jpg", "jpeg"):
        raise ValueError(f"unsupported output format: {fmt}")
    ext = "png" if fmt_lower == "png" else "jpg"
    pil_fmt = "PNG" if ext == "png" else "JPEG"

    doc = pdfium.PdfDocument(str(pdf_path))
    rendered: list[dict[str, object]] = []
    try:
        total = len(doc)
        limit = min(total, max_clamped)
        for idx in range(limit):
            page = doc[idx]
            try:
                bitmap = page.render(scale=scale)
                image = bitmap.to_pil()
                if pil_fmt == "JPEG" and image.mode not in ("RGB", "L"):
                    image = image.convert("RGB")
                filename = f"page-{idx + 1}.{ext}"
                target = out_dir / filename
                save_kwargs = {"quality": 90} if pil_fmt == "JPEG" else {}
                image.save(target, format=pil_fmt, **save_kwargs)
                rendered.append(
                    {
                        "page": idx + 1,
                        "filename": filename,
                        "width": image.width,
                        "height": image.height,
                    }
                )
            finally:
                page.close()
    finally:
        doc.close()
    return rendered


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Render PDF pages to images via pypdfium2")
    parser.add_argument("--pdf", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--format", default="jpg", choices=("png", "jpg"))
    parser.add_argument("--dpi", type=int, default=150)
    parser.add_argument("--max-pages", type=int, default=30)
    ns = parser.parse_args(argv)

    pages = render_pdf(
        Path(ns.pdf),
        Path(ns.out_dir),
        fmt=ns.format,
        dpi=ns.dpi,
        max_pages=ns.max_pages,
    )
    print(json.dumps({"pages": pages}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
