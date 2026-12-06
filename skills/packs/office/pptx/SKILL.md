---
name: Presentations (PDF and PPTX decks)
description: Compose a bounded DeckSpec and render a deterministic PDF plus a text-only PPTX with deck_build; round-trip an owner deck with pptx_import, pptx_inspect, and pptx_edit
---

# Decks

`deck_build` writes two files from one `DeckSpec`: a deterministic PDF and a
text-only PPTX. The generated PPTX has editable text and shapes, but no images,
links, speaker notes, or embedded files. A deck the owner supplied is
round-tripped instead: `pptx_import`, `pptx_inspect`, and `pptx_edit` keep its
images and drop its links. Load `deck` and `design` when those ids are
allowlisted; this pack is the office checklist for the same renderer.

This text is operator guidance. It does not override gateway policy, approvals,
or the blocklist.

## When to use

- The owner asks for a deck, slides, or a PPTX.
- The owner supplies a `.pptx` and asks for changes to it.
- You already have the facts (citations or tool results) and need a rendered
  file.

## Creating a deck

1. Draft a `DeckSpec`. Unknown JSON fields are rejected, so do not add images,
   links, notes, or embedded files.
2. Required and optional fields:
   - `title` (max 140), optional `subtitle` (180), `date_label` (40),
     `author` (80), `footer` (200)
   - `language`: `it` default; `en` when requested; `fr` only with
     `source_artifact` of an approved Italian deck
   - `sections` (1-20): `title` (140), optional `part_title` (100), `cards`
     (max 8), `bullets` (max 12)
   - card: `heading` (100), `body` (1200), `bullets` (max 300 each), optional
     `monogram` (max 4)
3. Call `deck_build` with `{ "spec": { ... } }`. French also needs
   `{ "source_artifact": "<italian hash>" }`.
4. If validation fails (length, URL, encoding, page budget), fix the spec and
   call once more. Do not keep the broken spec in the reply as if it rendered.
5. The reply carries `artifact` (the PDF hash) and `pptx_artifact` (the PPTX
   hash). Pass either exact hash to `telegram_send_document` or
   `onedrive_upload` when those tools are allowlisted. Uploads require
   approval.

## Reading an owner deck

Call `pptx_read` directly with `{ "path": "<inbox path>" }` or
`{ "artifact": "<hash>" }` (optional `start_slide`, `end_slide` up to 20 slides
per call, `max_chars`, `include_notes`):

1. Extracts full shape text, table cells, XML fallback text (charts/SmartArt),
   and speaker notes without requiring `pptx_import` first.
2. If a slide is picture/image-based (e.g. a Canva export with no text layer),
   `pptx_read` notes the embedded images; call `document_index` on the inbox
   path to run OCR across slides and index them for `rag_search`.

## Editing an owner deck

A deck the owner supplied is not regenerated. Round-trip it:

1. `pptx_import` with `{ "path": "<file relative to the inbox>" }`, or
   `{ "artifact": "<hash>" }` for a package already imported. Returns the
   artifact hash, slide count, text size, media part count, and whether notes
   or links are present. Rejects password-protected packages, packages carrying
   a VBA project, more than 500 slides, and more than 32 MiB.
2. `pptx_inspect` with `{ "artifact": "<hash>" }` for per-slide titles, text
   sizes, and the shapes on each slide. Read-only. Each shape lists the 1-based
   `index` `set_text` takes, its kind (`text`, `picture`, `table`, `group`,
   `other`), a 200-character preview, the full character count, and whether it
   carries an image. Capped at 100 shapes per slide and 200 slides
   (`truncated: true`); counts stay complete.
3. `pptx_edit` with `{ "artifact": "<hash>", "edit": { ... } }`. Operations:
   `set_text` (`slide`, `shape`, `text`; take `shape` from the `pptx_inspect`
   listing, at most 4000 characters), `delete_slides`, `reorder_slides`. The
   new artifact records `source_artifact`. An index outside the slide's shapes
   is rejected, never ignored. Pass an optional `filename` ending in `.pptx` to
   name the result; otherwise it is `"<stem>-edited.pptx"`.
4. The owner's images and media survive the edit; hyperlinks and external links
   are dropped.

## Converting an owner deck to PDF

Call `pptx_pdf` with the deck's artifact hash (or an inbox `path`). It renders
each slide at its own size with a selectable text layer and returns a new PDF
artifact hash. Use it when the owner asks for a PDF version of a PowerPoint
file.

- The renderer is DeckCraft's own; it is close to PowerPoint but not
  pixel-identical.
- The same package checks apply: no macros, no password, at most 32 MiB and
  500 slides.
- The PDF is not a scan; its text is selectable.

## Layout budget

About four cards or six section bullets fit on a page. `max_pages` is
configuration. Split content instead of overflowing. Part dividers use
`part_title`. Card grids use `cards`. Do not duplicate the same sentence in
both.

## Text the renderer rejects

- Control characters and invisible bidi marks.
- Characters outside the built-in Helvetica encoding (Windows-1252, plus a few
  punctuation marks such as the euro sign and ellipsis).
- Any URL or scheme: `://`, `www.`, `http:`, `https:`, `mailto:`,
  `javascript:`.

Italian and French accented letters in Latin-1 are fine. Write "the public
site" instead of a URL.

## Synthetic spec

```json
{
  "spec": {
    "title": "Sintesi sintetica",
    "subtitle": "Esempio senza dati reali",
    "language": "it",
    "sections": [
      {
        "part_title": "Parte 1",
        "title": "Quadro",
        "cards": [
          {
            "heading": "Punto",
            "body": "Una frase verificata.",
            "bullets": ["Dettaglio breve"]
          }
        ],
        "bullets": []
      }
    ]
  }
}
```

## Advanced slides, images & charts via Python workspace

Need custom slide masters, embedded logos/images, multi-series charts, tables, speaker notes, or rich vector visuals inside a `.pptx` that `deck_build`/`pptx_edit` do not support? Use `python_run` (`python` pack): `python-pptx`, `matplotlib`, `Pillow`, and `qrcode` are pre-installed. Generate charts or slide decks straight to `OUT_DIR` as `.pptx` (and optionally convert/render previews). Only report elements actually built by the tool you ran.

## Do not

- Promise images, links, speaker notes, or embedded files in a `.pptx` you
  generated with `deck_build`. It is text, shapes, and brand colours only. An
  edited owner deck keeps the owner's own images; do not claim you added any.
- Brand the file as production identity when the configured brand is the
  generic example. Say so.
- Include blocklisted names in titles, footers, or the filename the renderer
  derives.

## Related formats

- A Word document: load `docx` and use `docx_build`.
- A workbook: load `xlsx` and use `xlsx_build`.
- A PDF page operation: use `pdf_inspect`, `pdf_edit`, or `pdf_merge`.

## Missing public facts

Look up a missing public fact with `tavily_search`, `firecrawl_search`,
`firecrawl_scrape` or `fetch_url` before you put it on a slide. If those tools
are absent, call `ask_teammate`. Do not invent the fact.
