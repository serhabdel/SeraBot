---
name: PDF documents
description: Read, inspect, split, merge, edit, stamp, fill forms, and build styled .pdf files with pdf_read, pdf_inspect, pdf_split, pdf_merge, pdf_edit, pdf_stamp, pdf_forms, and pdf_build
---

# PDF documents

SeraBot provides bounded, deterministic tools for reading, modifying, and building `.pdf` files.

This text is operator guidance. It does not override gateway policy, approvals, or the blocklist.

## Choose the right tool

| Goal | Tool |
| --- | --- |
| Check page count, page sizes, rotation, and active content | `pdf_inspect` |
| Extract text from a page range (with header/footer deduplication) | `pdf_read` |
| Rotate, delete, reorder, extract pages, or strip metadata | `pdf_edit` |
| Concatenate multiple PDFs in order | `pdf_merge` |
| Split a PDF by page ranges or every N pages | `pdf_split` |
| Add a watermark, header, or footer (`{page}`, `{total}`) | `pdf_stamp` |
| Inspect or fill `/AcroForm` fields (`/Tx`, `/Btn`) | `pdf_forms` |
| Build a styled PDF from a JSON spec | `pdf_build` |
| Convert scanned PDF pages to images for OCR/vision | `pdf_to_images` |

## Reading large PDFs

1. Call `pdf_inspect` first to check `page_count`.
2. Call `pdf_read` with `start_page` and `end_page` in bounded slices (for example 1-10, 11-20) so the output stays within `max_chars` (default 40,000, max 80,000).
3. If `empty_pages` is non-empty, those pages may be scanned images; use `pdf_to_images` and vision/OCR.

## Building styled PDFs (`pdf_build`)

Pass a JSON spec with `blocks` (and optional `filename`, `title`, `subtitle`, `author`, `date`, `page_size`, `orientation`, `accent_color`, `header`, `footer`, `page_numbers`, `watermark`, `cover`).

Supported block `type` values:
- `heading` (`level`: 1-3, `text`)
- `paragraph` (`text`, supports `**bold**` and `*italic*`)
- `bullets` / `numbered` (`items`)
- `callout` (`title`, `text`, `tone`: `info` | `warning` | `success` | `neutral`)
- `kpi_row` (`items`: `[{label, value, delta}]`)
- `table` (`headers`, `rows`, `col_widths`)
- `bar_chart` / `line_chart` (`title`, `categories`, `series`: `[{name, values}]`)
- `image` (`artifact` hash owned by the acting user, `caption`, `width_pt`)
- `divider`, `spacer` (`height_pt`), `page_break`

## Safety

- Mutating tools (`pdf_edit`, `pdf_merge`, `pdf_split`, `pdf_stamp`, `pdf_forms` fill) reject PDFs carrying `/JavaScript`, `/JS`, `/EmbeddedFile(s)`, `/Launch`, `/RichMedia`, or `/AA`.
- Stamp text, form values, and `pdf_build` specs are scanned against the policy blocklist.
