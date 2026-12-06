from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path

import pytest

WORKSPACE_DIR = Path(__file__).resolve().parents[1]
RUNNER_PY = WORKSPACE_DIR / "runner.py"
RENDER_PY = WORKSPACE_DIR / "render_pdf_pages.py"


def _run_in_runner(
    tmp_path: Path,
    code: str,
    *,
    args: dict | None = None,
    block_network: bool = True,
) -> subprocess.CompletedProcess[str]:
    work = tmp_path / "work"
    work.mkdir(parents=True, exist_ok=True)
    script = tmp_path / "script.py"
    script.write_text(code, encoding="utf-8")
    cmd = [
        sys.executable,
        "-I",
        str(RUNNER_PY),
        "--script",
        str(script),
        "--work-dir",
        str(work),
        "--block-network",
        "1" if block_network else "0",
    ]
    if args is not None:
        args_file = tmp_path / "args.json"
        args_file.write_text(json.dumps(args), encoding="utf-8")
        cmd.extend(["--args-json", str(args_file)])
    return subprocess.run(cmd, capture_output=True, text=True, timeout=60)


def test_runner_blocks_network_subprocess_and_outside_writes(tmp_path: Path) -> None:
    net_res = _run_in_runner(
        tmp_path,
        "import socket\ns = socket.socket()\ns.connect(('1.1.1.1', 80))\n",
    )
    assert net_res.returncode != 0
    assert "forbidden" in net_res.stderr

    sub_res = _run_in_runner(
        tmp_path,
        "import subprocess\nsubprocess.Popen(['echo', 'hi'])\n",
    )
    assert sub_res.returncode != 0
    assert "forbidden" in sub_res.stderr

    escape_target = tmp_path / "outside.txt"
    fs_res = _run_in_runner(
        tmp_path,
        f"with open({str(escape_target)!r}, 'w', encoding='utf-8') as f:\n    f.write('x')\n",
    )
    assert fs_res.returncode != 0
    assert "forbidden" in fs_res.stderr
    assert not escape_target.exists()


def test_runner_passes_args_and_in_out_dirs(tmp_path: Path) -> None:
    work = tmp_path / "work"
    (work / "in").mkdir(parents=True, exist_ok=True)
    (work / "in" / "hello.txt").write_text("SeraBot", encoding="utf-8")
    res = _run_in_runner(
        tmp_path,
        """
import os, json
with open(os.path.join(IN_DIR, 'hello.txt'), 'r', encoding='utf-8') as f:
    txt = f.read()
out = os.path.join(OUT_DIR, 'result.json')
with open(out, 'w', encoding='utf-8') as f:
    json.dump({'greeting': f"{ARGS['prefix']} {txt}"}, f)
print('OK')
""",
        args={"prefix": "Ciao"},
    )
    assert res.returncode == 0, res.stderr
    assert "OK" in res.stdout
    data = json.loads((work / "out" / "result.json").read_text(encoding="utf-8"))
    assert data == {"greeting": "Ciao SeraBot"}


def test_runner_executes_office_chart_and_pdf_libraries(tmp_path: Path) -> None:
    pytest.importorskip("reportlab")
    pytest.importorskip("docx")
    pytest.importorskip("openpyxl")
    pytest.importorskip("pptx")
    pytest.importorskip("matplotlib")
    pytest.importorskip("pandas")
    pytest.importorskip("pypdfium2")

    code = """
import os
import pandas as pd
import matplotlib.pyplot as plt
from docx import Document
from openpyxl import Workbook
from pptx import Presentation
from reportlab.pdfgen import canvas

# 1. Chart with matplotlib + pandas
df = pd.DataFrame({'month': ['Jan', 'Feb', 'Mar'], 'rev': [10, 25, 18]})
fig, ax = plt.subplots()
ax.bar(df['month'], df['rev'])
chart_path = os.path.join(OUT_DIR, 'chart.png')
fig.savefig(chart_path)
plt.close(fig)

# 2. PDF with ReportLab
pdf_path = os.path.join(OUT_DIR, 'report.pdf')
c = canvas.Canvas(pdf_path)
c.drawString(72, 720, 'Synthetic Vector Report')
c.save()

# 3. DOCX with embedded image
doc = Document()
doc.add_heading('Test Report', level=1)
doc.add_picture(chart_path)
doc.save(os.path.join(OUT_DIR, 'report.docx'))

# 4. XLSX with formulas & styling
wb = Workbook()
ws = wb.active
ws['A1'] = 'Item'
ws['B1'] = 'Amount'
ws['A2'] = 'Alpha'
ws['B2'] = 42
ws['B3'] = '=SUM(B2:B2)'
wb.save(os.path.join(OUT_DIR, 'sheet.xlsx'))

# 5. PPTX with slide & chart image
prs = Presentation()
slide = prs.slides.add_slide(prs.slide_layouts[5])
slide.shapes.title.text = 'Slide 1'
prs.save(os.path.join(OUT_DIR, 'deck.pptx'))
"""
    res = _run_in_runner(tmp_path, code)
    assert res.returncode == 0, res.stderr
    out = tmp_path / "work" / "out"
    for name in ("chart.png", "report.pdf", "report.docx", "sheet.xlsx", "deck.pptx"):
        assert (out / name).is_file() and (out / name).stat().st_size > 0

    # 6. Rasterize vector PDF via render_pdf_pages.py
    img_dir = tmp_path / "rendered"
    render_res = subprocess.run(
        [
            sys.executable,
            "-I",
            str(RENDER_PY),
            "--pdf",
            str(out / "report.pdf"),
            "--out-dir",
            str(img_dir),
            "--format",
            "png",
            "--dpi",
            "100",
        ],
        capture_output=True,
        text=True,
        timeout=60,
    )
    assert render_res.returncode == 0, render_res.stderr
    payload = json.loads(render_res.stdout)
    assert len(payload["pages"]) == 1
    assert (img_dir / "page-1.png").is_file()
