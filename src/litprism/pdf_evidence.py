"""Read-only visual locators for archived PDF evidence. Never infer support."""
import base64
import hashlib
import re
import threading
import unicodedata

from .attachments import blob_path, list_for_paper
from .pdf_layout import reading_layout

_render_lock = threading.Lock()


def pdf_digest(kb, chunk):
    if not chunk.get('material_id') or not chunk.get('page'):
        return None
    hashes = {a['sha256'] for a in list_for_paper(kb, chunk['paper_id'])
              if a['material_id'] == chunk['material_id'] and (a['ext'] or '').lower() == '.pdf'}
    # Never substitute a current version or choose between different originals.
    if len(hashes) == 1 and re.fullmatch('[0-9a-f]{64}', next(iter(hashes))):
        return hashes.pop()
    return None


def _normalize(text):
    return re.sub(r'[\s\u00ad]', '', unicodedata.normalize('NFKC', text))


def _boxes(page, text):
    import pymupdf as pdf

    if '表格区域' in text:
        _, tables = reading_layout(page)
        regions = [pdf.Rect(t['bbox']) for t in tables
                   if re.search(re.escape(t['locator']) + r'(?!\d)', text)]
        if regions:
            return 'table', regions

    # Match the whole excerpt in extraction order, including individual cells.
    # Drop a terminal hyphen only at the same word wrap as ingest.clean_text.
    parts, lines = [], []
    offset = 0
    for block in page.get_text('rawdict', flags=pdf.TEXTFLAGS_RAWDICT & ~pdf.TEXT_PRESERVE_IMAGES)['blocks']:
        for line in block.get('lines', []):
            chars = []
            for span in line['spans']:
                for ch in span['chars']:
                    value = _normalize(ch['c'])
                    if value:
                        chars.append((offset, offset + len(value), ch['bbox']))
                        parts.append(value)
                        offset += len(value)
            if chars:
                lines.append(chars)
                parts.append('\n')
                offset += 1
    raw = ''.join(parts)
    skip = {m.start() for m in re.finditer(r'(?<=\w)-\n(?=\w)', raw)}
    needle = _normalize(text)
    matches = set()
    for omitted in (set(), skip):
        indices = [i for i, ch in enumerate(raw) if ch != '\n' and i not in omitted]
        stream = ''.join(raw[i] for i in indices)
        start = stream.find(needle)
        if needle and start >= 0:
            if stream.find(needle, start + 1) >= 0:
                return 'page', []
            matches.add((indices[start], indices[start + len(needle) - 1]))
    if len(matches) != 1:
        return 'page', []
    first, last = matches.pop()
    boxes = []
    for line in lines:
        rect = pdf.Rect()
        for a, b, bbox in line:
            if a <= last and b > first:
                rect |= pdf.Rect(bbox)
        if not rect.is_empty:
            boxes.append(rect)
    return 'excerpt', boxes


def render_page(cfg, digest, number, text):
    import pymupdf as pdf

    data = blob_path(cfg, digest).read_bytes()
    if hashlib.sha256(data).hexdigest() != digest:
        raise ValueError('original changed')
    with _render_lock, pdf.open(stream=data, filetype='pdf') as doc:
        if not 1 <= number <= len(doc):
            raise ValueError('invalid physical page')
        page = doc[number - 1]
        bounds = page.rect
        kind, boxes = _boxes(page, text)
        marks = []
        for box in boxes:
            rect = (box * page.rotation_matrix) & bounds
            if not rect.is_empty:
                marks.append([rect.x0 / bounds.width, rect.y0 / bounds.height,
                              rect.width / bounds.width, rect.height / bounds.height])
        scale = min(3.5, 3200 / max(bounds.width, bounds.height))
        pix = page.get_pixmap(matrix=pdf.Matrix(scale, scale), alpha=False, annots=False)
        return {'page': number, 'kind': kind if marks else 'page', 'marks': marks,
                'png': base64.b64encode(pix.tobytes('png')).decode('ascii')}
