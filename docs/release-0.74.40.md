# Release 0.74.40 — Drag-and-drop fix, visual Library previews, PDF reading fixes & ReportLab PDF builder

Patch batch on top of 0.74.39.

## Desktop drag-and-drop & Library UX

- **Windows drag-and-drop fix (`file.txt 7 B` bug):** Chat (`ui/chat.rs`), mail composer (`ui_mail.rs`), and the JS paste/drop bridges (`ui_files.rs`, `ui_mail_compose.rs`) now ignore Dioxus's synthetic `file.txt` placeholder (`!event.isTrusted`) and read real dropped OS files via `HasFileData::files()`.
- **Library Grid/List persistence:** `UiPrefs.library_view_mode` (`creds.rs`) persists the member's last-used `"list"` / `"grid"` toggle across launches.

## Real visual document previews (Library popup & PreviewDock)

- **Server `GET /v1/artifacts/{hash}/preview-pdf` (`api/preview.rs`, `PdfConfig`):** Serves PDFs directly, or converts `.docx` / `.pptx` / `.xlsx` / `.xlsm` into cached PDFs using optional LibreOffice headless (`[pdf] libreoffice_preview = true`) with built-in Rust fallback (`wordcraft-pdf` for DOCX, `deckcraft-pdf` for PPTX), strictly UID-scoped.
- **Native WebView2 PDF viewer (`NativePdfViewer` in `ui_files.rs`):** Renders real PDFs inside WebView2's built-in Chromium PDF viewer via `blob:` URLs (revoked on change/drop), used in both the Library popup and `PreviewDock` (with SVG fallback).
- **Upgraded `LibraryItemDialog` (`ui_library.rs`, `system.css`):** Full-height `.viewer-modal` with compact metadata strip, view-mode toggles (`Pages | Document | Text`, `Pages | Slides | Text`, `Sheet | PDF`, `Pages | Text`, `Rendered | Raw`, `Table | Raw`), shared `RichDocxView`, `RichPptxView`, `RichXlsxView`, `MarkdownBody`, and styled CSV table.

## Server PDF reading & OCR fixes

- **Resilient per-page extraction (`documents.rs`):** `extract_pdf_pages_bounded` falls back to `extract_pdf_page_literals` (handling `Tj`/`TJ`/`'`/`"` and UTF-16BE) when `lopdf::Document::extract_text` fails on a single page, instead of failing the whole PDF.
- **Page-range reading & header deduplication:** New `extract_pdf_page_range` supports 1-based page ranges, empty-page reporting, and optional deduplication of repeated headers/footers across pages.
- **Mixed-PDF OCR & vision (`documents.rs`, `attachments.rs`):** `ingest_file` triggers OCR for mixed PDFs with scanned pages and merges OCR text only onto empty pages; `extract_pdf_images_for_empty_pages` delivers scanned-page images from mixed PDFs to vision models.

## PDF tools, opt-in ReportLab builder & Office PDF skill

- **Pure-Rust PDF tools (`pdf_ops.rs`):** Added `pdf_read`, `pdf_split`, `pdf_stamp` (watermark/header/footer with `{page}`/`{total}`), and `pdf_forms` (`inspect`/`fill` `/AcroForm` fields).
- **Hybrid `pdf_build` (`pdf_reportlab.rs`, `services/pdf_builder/`):** Pure-Rust `wordcraft-pdf` renderer by default; opt-in `[pdf] reportlab_enabled = true` uses a SeraBot-managed Python venv (`reportlab==4.2.5`, `pillow==11.1.0`) to render strict JSON specs (cover, headings, callouts, KPI cards, tables, bar/line charts, UID-scoped images) with policy blocklist scanning and active-content inspection.
- **New skill:** `skills/packs/office/pdf/SKILL.md` (compiled into `shipped.rs`, `BUILTIN_SKILLS` = 40).
