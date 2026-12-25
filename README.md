<p align="center"><img src="assets/logo.png" alt="MuCraft logo" width="240"></p>

# MuCraft

MuCraft reads, draws, changes, signs and converts documents (PDF, Word, Excel, PowerPoint, OpenDocument, iWork, HTML, Markdown, EPUB, PostScript, CorelDRAW, Visio, images and many others) in place of MuPDF and Gotenberg: what `mutool` and PyMuPDF do with documents, and what Gotenberg answers over HTTP, faster than both ([numbers](https://github.com/portable-document-format/MuCraft/blob/main/docs/performance.md)). It is written in Rust with nothing but `std`, under the MIT licence, and clean-room: from the public specifications, with no code of MuPDF read or ported.

<table>
<tr>
<td align="center" valign="top" width="25%"><h2>28×</h2>as fast as MuPDF on Artifex's own benchmark: every page to PNG in 6.5 s, not 180 s (2.4× on one thread)</td>
<td align="center" valign="top" width="25%"><h2>87×</h2>as many web pages a second as Gotenberg: 1921, not 22</td>
<td align="center" valign="top" width="25%"><h2>40×</h2>as fast as Gotenberg with a Word document of 1842 pages: 0.37 s, not 14.7 s</td>
<td align="center" valign="top" width="25%"><h2>1/48</h2>of the size: the image of the server has 52 MB, that of Gotenberg 2.5 GB</td>
</tr>
<tr>
<td align="center" valign="top"><h2>2.3×</h2>as fast as MuPDF over 10 196 real PDF files, both on one thread</td>
<td align="center" valign="top"><h2>0</h2>of 10 199 files whose text MuPDF gives more than 2 ms sooner</td>
<td align="center" valign="top"><h2>0.5 s</h2>until 500 requests at the same moment are answered; Gotenberg needs 22.8 s</td>
<td align="center" valign="top"><h2>4 ms</h2>from the start of the server to its first web page; Gotenberg takes 1.8 s</td>
</tr>
</table>

| Part | What it is |
|---|---|
| [MuCraft](https://github.com/portable-document-format/MuCraft) | the library, for Rust and C, and the program `mucraft`, which does what `mutool` does |
| [mucraft-server](https://github.com/portable-document-format/mucraft-server) | the routes of Gotenberg and the operations of MuPDF's tools over HTTP; the image `nbkabdulaxadov/mucraft-server` |
| [mucraft-python](https://github.com/portable-document-format/mucraft-python) | for Python, with the names of PyMuPDF: `pip install mucraft` |
| [mucraft-csharp](https://github.com/portable-document-format/mucraft-csharp) | for .NET: `dotnet add package MuCraft` |

This repository has the library and the program `mucraft`.

## What it does

- **Opens** PDF, Word, Excel and PowerPoint (new and old formats), OpenDocument and OpenOffice.org 1 files, Apple Keynote, Pages and Numbers, Hangul (HWP and HWPX), WordPerfect, Lotus Word Pro, ClarisWorks, MacWrite, Windows Write, Text602 and Pocket Word documents, Pocket Excel workbooks, Visio, CorelDRAW and AutoCAD DXF drawings, Publisher, PostScript and EPS, CGM, RTF, CSV, EPUB, Kindle (MOBI, AZW3) and Palm books, FB2, HTML with its JavaScript, Markdown, plain text, MathML, XPS, SVG, comic books and images
- **Draws** pages as images (PNG, JPEG, WebP, SVG) and **extracts** their text, also as Markdown, HTML or JSON
- **Converts** any of these to PDF, with the text still searchable
- **Edits** PDF: merge, split, reorder, rotate, crop, stamp, annotate, redact, fill forms, encrypt and decrypt, make smaller, change metadata, bookmarks and attached files, one by one or several in turn
- **Serves** all this over HTTP with the routes of Gotenberg and the operations of MuPDF's tools: [mucraft-server](https://github.com/portable-document-format/mucraft-server)
- **Signs** PDF and verifies signatures, with time stamps and revocation checks

Everything in detail: [docs/features.md](docs/features.md)

## Quick start

```sh
cargo build --release

mucraft draw -r 150 -o page%d.png file.pdf   # pages to images
mucraft draw -F txt file.pdf                 # text
mucraft convert -o out.pdf letter.docx       # any document to PDF
mucraft merge -o all.pdf a.pdf b.pdf 2-5
```

All commands: [docs/cli.md](docs/cli.md). What is new: [CHANGELOG.md](CHANGELOG.md)

```rust
let doc = mucraft::Document::open("file.pdf")?;
let text = mucraft::text::extract_text(&doc.page(0)?);
```

```python
import mucraft                                  # names as in PyMuPDF
mucraft.open("letter.docx").save("letter.pdf")
```

```csharp
using var doc = MuCraft.Document.Open("letter.docx");   // .NET 8 to 11
doc.Save("letter.pdf");
```

```sh
pip install mucraft
dotnet add package MuCraft
docker run --rm -p 3000:3000 nbkabdulaxadov/mucraft-server
```

The HTTP server and the packages for Python and .NET have repositories of their own: [mucraft-server](https://github.com/portable-document-format/mucraft-server), [mucraft-python](https://github.com/portable-document-format/mucraft-python) and [mucraft-csharp](https://github.com/portable-document-format/mucraft-csharp). The packages are for Linux and Windows, on x64 and ARM64.

More about the library, also for C, and the source tree: [docs/library.md](docs/library.md)

## Speed

### Against MuPDF

<picture>
<source media="(prefers-color-scheme: dark)" srcset="assets/mupdf-dark.svg">
<img src="assets/mupdf-light.svg" alt="How many times as fast as MuPDF: from 2.7 times for merging files to 28 times for Artifex's own benchmark; 1.5 to 10 times on one thread" width="880">
</picture>

Not only on chosen files. Every PDF file of a corpus of 10 319, from the web, from US authorities and from the tests of PDFium and pdf.js, both programs on one thread:

| | MuPDF | MuCraft | MuCraft is over 2 ms slower on |
|---|---|---|---|
| drawing pages 1–3 at 150 dpi | 476 s | **204 s** | 33 files, by 0.5 s in all |
| the text of all pages | 149 s | **64 s** | none |
| 99 of 100 files are drawn within (72 dpi) | 170 ms | **85 ms** | |
| the slowest file | stopped after 60 s | **1.2 s** | |
| most memory for a file | 6.8 GB | **0.62 GB** | |

And where files get extreme, on one thread:

| | MuPDF | MuCraft |
|---|---|---|
| the text of 100 000 pages | 36 s | **15.3 s** (4.0 s on four cores) |
| the last of 100 000 pages | 0.33 s | **0.08 s** |
| merging 1000 files | 3.6 s | **0.07 s** |
| making a file of 100 000 pages smaller | 6.2 s | **0.67 s** |
| a page with a million paths | 120 s | **37 s** |
| a page with 500 000 lines of text | 4.7 s, 733 MB | **0.7 s, 73 MB** |
| a picture of 400 megapixels | 0.87 s | **0.14 s** |

### Against Gotenberg

<picture>
<source media="(prefers-color-scheme: dark)" srcset="assets/gotenberg-dark.svg">
<img src="assets/gotenberg-light.svg" alt="How many times as many requests a second as Gotenberg: from 2.4 times for encrypting to 442 times for an Excel workbook" width="880">
</picture>

| | Gotenberg | MuCraft server |
|---|---|---|
| an invoice as a web page, one client | 76 ms | **1.5 ms** |
| nine different tasks mixed, 32 clients | 15.5 a second | **176 a second** |
| most memory in that time | 1.4 GB | **0.46 GB** |
| 500 invoices at the same moment | 22.8 s | **0.5 s** |
| 500 Word documents at the same moment | 241 of them fail | **1.1 s, none fails** |
| a web page with a table of 100 000 rows, 2001 pages | fails after 25 s, 19.7 GB | **4.6 s, 2.3 GB** |
| a Word document of 1842 pages | 14.7 s | **0.37 s** |
| 100 Word documents, merged | 13.7 s | **0.15 s** |
| the first web page after the start | 1.8 s | **4 ms** |
| size of the image | 2.5 GB | **52 MB** |

### Where MuCraft is behind

Making files smaller and merging many take more memory than with MuPDF (405 MB against 178 MB for 100 000 pages, 57 MB against 31 MB for 1000 files). Chromium knows more of CSS, and LibreOffice more of old documents.

All measurements and how they were made: [docs/performance.md](docs/performance.md)

## License

MIT. See LICENSE and THIRD_PARTY.md. The fonts that are part of the program, Liberation (SIL OFL 1.1) and DejaVu Sans, have their own licences; the Adobe Glyph List data is BSD-3-Clause; the JPEG XR decoder is a port of jxrlib (BSD-2-Clause).
