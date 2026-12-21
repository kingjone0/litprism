"""Metadata extraction regressions for Markdown titles and PDF author heuristics."""
from pathlib import Path

from litprism.ingest import Page, _extract_metadata, load_document


def test_markdown_title_strips_heading_markers(tmp_path: Path):
    md = tmp_path / "note.md"
    md.write_text("# DeltaNote Reading Memo\n\nBody text for offline verification.\n" * 6, encoding="utf-8")
    doc = load_document(md)
    assert doc.title == "DeltaNote Reading Memo"


def test_prose_line_is_not_mistaken_for_pdf_authors():
    pages = [
        Page(
            1,
            "OrchidAlpha Attention Efficiency Study\n"
            "89.1% accuracy while OrchidAlpha achieves 92.4% accuracy on Benchmark X. We evaluate\n"
            "robustness under fixed windows.\n",
        )
    ]
    meta = _extract_metadata(pages, {"title": "OrchidAlpha Attention Efficiency Study"})
    assert meta["authors"] == []


def test_real_author_line_still_extracted():
    pages = [
        Page(
            1,
            "Sample Paper Title for Testing\n"
            "Tom B. Brown*, Ashish Vaswani, Jacob Devlin\n"
            "Abstract\n"
            "We study language modeling.\n",
        )
    ]
    meta = _extract_metadata(pages, {"title": "Sample Paper Title for Testing"})
    assert meta["authors"] == ["Tom B. Brown*", "Ashish Vaswani", "Jacob Devlin"]
