# Release 0.74.41 — PPTX reading & indexing, stuck Sending/scroll lock fix, title leak fix & ElevenLabs guard

Patch batch on top of 0.74.40.

## Stuck `Sending…` & chat scroll lock fix

- **Attachment-link timing fix (`runtime/turn_loop.rs`):** Chat attachments are now linked to the turn (`attach_chat_attachments_to_turn`) alongside `append_message` *before* memory recall and local embedding loads, eliminating the window where `GET /v1/conversations/{id}/messages` returned user rows with empty attachment chips.
- **Monotonic optimistic IDs & tolerant pairing (`session.rs`, `session/orchestration.rs`, `state.rs`):** Replaced `Instant::now().elapsed().as_nanos()` (`opt-0` collisions) with monotonic `next_optimistic_id()`, aligned optimistic user content with server trimming / `"Please review the attached file(s)."` normalization, preserved local attachment chips during transient empty server chips, added stale `opt-*` cleanup (`is_stale_orphaned_opt`, `reconcile_trailing_optimistic`) when replies already landed, and ensured completed turns never stay stuck on `Sending…` or keep the Stop button locked.
- **Scroll unlock (`ui/chat.rs`, `chat_scroll.rs`):** Added `last_pinned_opt` + `is_new_own_send` so a pending `opt-*` row force-pins to bottom only once instead of on every background poll/SSE tick, letting users scroll freely while waiting or reading history.

## Conversation title sanitizer

- **No more `[The user attached` in titles (`util.rs`, `runtime/turn_loop.rs`, `bot_chats.rs`):** Added `strip_attachment_block` in both server auto-naming (`clean_title_source` and `run_turn` auto-title call) and desktop fallback title derivation (`derive_title_from_message`).

## Full PPTX reading, indexing & vision support

- **New `pptx_read` tool (`pptx_ops.rs`, `tools.rs`, `collaboration.rs`):** Read-only slide reader accepting an inbox `path` or `artifact` hash, paged by `start_slide` / `end_slide` (up to 20 slides per call) and `max_chars`, extracting shape text, table cells (`row | cell`), OOXML `<a:t>` / `<c:v>` fallback text (SmartArt/charts/alternate content + validation fallback after `preflight`), and speaker notes.
- **PPTX indexing & OCR (`documents.rs`):** Added `DocumentKind::Pptx` so `document_index` and `indexable_files` index `.pptx` decks slide-by-slide and trigger OCR on embedded slide images (via `extract_slide_images`) or rendered PDF fallback for image-based presentations (e.g., Canva exports).
- **Inline PPTX vision fallback & hints (`attachments.rs`, `image_edit.rs`, `skills/packs/office/pptx/SKILL.md`):** `load_images_for_model` extracts bounded slide raster images for vision models when a `.pptx` lacks a text layer; `render_for_model` guides bots to `pptx_read` / `document_index`; `pdf_to_images` errors now direct text-PDF readers to `pdf_read` instead of `pdf_inspect`.

## ElevenLabs tool guard & `maker` toolset update

- **Tool scope guard (`elevenlabs_mcp.rs`):** Tightened `elevenlabs_mcp_search_tools`, `elevenlabs_mcp_describe_tool`, and `elevenlabs_mcp_call` descriptions to clearly scope them to voice/audio/media tasks only and prohibit using them for document/PDF/PPTX reading or conversion.
- **`maker` fleet template (`bots/maker.toml`, `prompts/maker.txt`):** Added `"pdf"` skill and `pptx_read`, `pdf_read`, `pdf_split`, `pdf_stamp`, `pdf_forms`, `pdf_build` tools with matching prompt guidance.
