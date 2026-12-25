#!/usr/bin/env python3
"""Draws the charts of README.md from the tables of docs/performance.md.

usage: tools/charts.py

Writes assets/mupdf-*.svg and assets/gotenberg-*.svg, light and dark, and prints the numbers that
README.md has of them. A row of the document that is not there any more is an error.
"""
import os, re
from html import escape

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DOC = open(f'{ROOT}/docs/performance.md', encoding='utf-8').read()
LOOK = {
    'light': {'text': '#1f2328', 'soft': '#59636e', 'line': '#d1d9e0', 'all': '#257de0', 'one': '#f47230'},
    'dark': {'text': '#f0f6fc', 'soft': '#9198a1', 'line': '#3d444d', 'all': '#338ced', 'one': '#e76624'},
}


def row(name):
    """The numbers of the row of that name, times in milliseconds."""
    found = [l for l in DOC.split('\n') if l.startswith(f'| {name} |')]
    assert len(found) == 1, f'{len(found)} rows are called "{name}"'
    out = []
    for cell in found[0].split('|')[2:-1]:
        m = re.search(r'(\d+(?: \d{3})*(?:\.\d+)?)( s\b)?', cell.replace('*', ''))
        out.append(float(m[1].replace(' ', '')) * (1000 if m[2] else 1) if m else None)
    return out


def total(names, columns):
    rows = [row(n) for n in names]
    return [sum(r[c] for r in rows) for c in columns]


def said(ms):
    return f'{ms / 1000:.0f} s' if ms >= 9950 else f'{ms / 1000:.1f} s' if ms >= 1000 else f'{ms:.0f} ms'


def times(v):
    return f'{v:.0f}×' if v >= 9.95 else f'{v:.1f}×'


DOCS = ['RELEASE-NOTES', 'improvingDisassembly', 'manual', 'rfbproto-3.8', 'introduction', 'shared-mime-info-spec', 'data', 'test_document', 'default-testpage', 'form_english', 'form_russian', 'qoi-specification']
MERGED = ['merging the 12 documents above', 'merging 25 files of the web', 'merging 48 files of the web, 32 MB', 'merging 34 papers of US authorities', 'merging 48 papers of US authorities, 31 MB']
PAGES = f'{total(DOCS, (0,))[0]:.0f}'
# Name, then the times of MuPDF, MuCraft on one thread and MuCraft as it comes.
MUPDF = [
    ("Artifex's own benchmark: every page to PNG", row('draw')),
    (f'12 documents, {PAGES} pages, to PNG', total(DOCS, (4, 5, 6))),
    ('Images and fonts out of 23 files', row('extracting images and fonts')[1:]),
    ('A watermark on every page of 15 files', row('a watermark on every page')[1:]),
    ('JPEG scans in colour, 300 dpi', row('JPEG colour, 300 dpi')[1:]),
    ('CCITT G4 scans, 600 dpi', row('CCITT G4, 600 dpi')[1:]),
    ('JPEG 2000 scans, 300 dpi', row('JPEG 2000, 300 dpi')[1:]),
    ("Artifex's own benchmark: the text", row('text')),
    (f'12 documents, {PAGES} pages, to PPM', total(DOCS, (1, 2, 3))),
    ('Making 12 documents smaller', row('optimizing the 12 documents, all together')),
    ('Merging 167 files', total(MERGED, (0, 1, 2))),
]
# Name, then the requests a second of Gotenberg and of the image of mucraft-server.
GOTENBERG = [(name, row(of)[3:5]) for name, of in [
    ('Excel workbook', 'Excel workbook, 1 page'),
    ('OpenDocument text with pictures', 'OpenDocument text with pictures'),
    ('Web page: an invoice', 'web page: an invoice'),
    ('Word document, 2 pages', 'Word document, 2 pages'),
    ('Web page: header, footer and a font', 'web page with header, footer and a font, 3 pages'),
    ('Markdown', 'Markdown'),
    ('Web page: a table over 41 pages', 'web page: a table of 2000 rows, 41 pages'),
    ('Merging 10 PDF files', 'merging 10 PDF files'),
    ('Encrypting a PDF file', 'encrypting a PDF file'),
]]
W, LEFT, RIGHT = 880, 350, 60


def bar(x, y, w, h, color):
    """Square where it begins, round where it ends."""
    r = min(4, w)
    return f'<path d="M{x} {y}h{w - r:.1f}a{r} {r} 0 0 1 {r} {r}v{h - 2 * r}a{r} {r} 0 0 1 -{r} {r}h-{w - r:.1f}z" fill="{color}"/>'


def chart(name, title, about, rows, series, line):
    """rows: name, small print, how many times as fast for each of the series (key, name)."""
    top = 96 if len(series) > 1 else 72
    thick, gap = (15, 2) if len(series) > 1 else (18, 0)
    band = len(series) * (thick + gap) + (18 if len(series) > 1 else 26)
    height = top + band * len(rows) + 8
    most = max(max(r[2]) for r in rows)
    for mode, c in LOOK.items():
        def text(x, y, s, size=13, color='text', more=''):
            return f'<text x="{x:.1f}" y="{y:.1f}" font-size="{size}" fill="{c[color]}"{more}>{escape(s)}</text>'
        out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {height}" width="{W}" height="{height}" font-family="-apple-system, \'Segoe UI\', \'Noto Sans\', Helvetica, Arial, sans-serif" role="img">',
               f'<title>{escape(title)}</title>', text(0, 22, title, 19, more=' font-weight="600"'), text(0, 44, about, 13, 'soft')]
        if len(series) > 1:
            x = LEFT
            for key, label in series:
                out += [f'<rect x="{x}" y="60" width="12" height="12" rx="3" fill="{c[key]}"/>', text(x + 18, 71, label)]
                x += 190
        out.append(f'<path d="M{LEFT} {top - 6}V{height - 8}" stroke="{c["line"]}"/>')
        for i, (label, small, values) in enumerate(rows):
            y = top + i * band
            middle = y + (len(series) * (thick + gap) - gap) / 2
            out += [text(0, middle - 2, label, 14), text(0, middle + 15, small, 12, 'soft')]
            for k, (v, (key, _)) in enumerate(zip(values, series)):
                w = max(v / most * (W - LEFT - RIGHT), 2)
                at = y + k * (thick + gap)
                out += [bar(LEFT, at, w, thick, c[key]), text(LEFT + w + 7, at + thick - 3, times(v), 13, more=' font-weight="600"' if k == 0 else '')]
        if line:
            x = LEFT + (W - LEFT - RIGHT) / most
            out += [f'<path d="M{x:.1f} {top - 6}V{height - 8}" stroke="{c["soft"]}" stroke-width="1.5" stroke-dasharray="6 4"/>', text(0, 71, line, 12, 'soft')]
        out.append('</svg>\n')
        with open(f'{ROOT}/assets/{name}-{mode}.svg', 'w', encoding='utf-8') as f:
            f.write('\n'.join(out))


def main():
    rows = sorted(((n, f'{said(m)} → {said(a)}, or {said(o)} on one thread', (m / a, m / o)) for n, (m, o, a) in MUPDF), key=lambda r: -r[2][0])
    chart('mupdf', 'How many times as fast as MuPDF', 'mutool 1.29 uses one thread unless told otherwise; MuCraft all cores, and on one thread the like-for-like comparison',
          rows, [('all', 'MuCraft as it comes'), ('one', 'MuCraft on one thread')], 'Dashed line: MuPDF, 1×')
    for n, s, v in rows:
        print(f'{n:44} {times(v[0]):>5} {times(v[1]):>5}  {s}')
    rows = sorted(((n, f'{g:g} → {f"{m:,.0f}".replace(",", " ")} a second', (m / g,)) for n, (g, m) in GOTENBERG), key=lambda r: -r[2][0])
    chart('gotenberg', 'How many times as many requests a second as Gotenberg', 'Gotenberg 8.37 and mucraft-server on the same four cores, 32 clients at once; Gotenberg is 1×', rows, [('all', '')], '')
    for n, s, v in rows:
        print(f'{n:44} {times(v[0]):>5}        {s}')


main()
