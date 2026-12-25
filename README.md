<p align="center"><img src="assets/logo.png" alt="MuCraft logo" width="240"></p>

# MuCraft

MuCraft reads, draws, changes, signs and converts documents (PDF, Word, Excel, PowerPoint, OpenDocument, iWork, HTML, Markdown, EPUB, PostScript, CorelDRAW, Visio, images and many others) in place of MuPDF and Gotenberg: what `mutool` and PyMuPDF do with documents, and what Gotenberg answers over HTTP, faster than both ([numbers](https://github.com/portable-document-format/MuCraft/blob/main/docs/performance.md)). It is written in Rust with nothing but `std`, under the MIT licence, and clean-room: from the public specifications, with no code of MuPDF read or ported.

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

Milliseconds for the whole run at 150 dpi; lower is better.

| | pages | MuPDF | MuCraft, 1 thread | MuCraft, all cores |
|---|---|---|---|---|
| RELEASE-NOTES.pdf to PNG | 206 | 4529 | 1191 | 102 |
| RELEASE-NOTES.pdf to PPM | 206 | 494 | 363 | 85 |
| RELEASE-NOTES.pdf, its text | 206 | 109 | 76 | 15 |
| colour JPEG scans to PPM | 8 | 565 | 213 | 40 |
| JPEG 2000 scans to PPM | 4 | 1120 | 636 | 145 |
| Artifex's own comparison: copy 8 files | | 932 | 559 | 261 |
| … their text | | 3844 | 2129 | 604 |
| … every page to PNG | | 180 205 | 76 123 | 6546 |

The server against Gotenberg 8.37, both on the same four cores, 32 clients at once:

| requests a second | Gotenberg | MuCraft, the build of its container |
|---|---|---|
| web page: an invoice | 22 | 1921 |
| Word document of 2 pages | 8.8 | 642 |
| Excel workbook | 11 | 4857 |
| merging 10 PDF files | 234 | 696 |
| nine different tasks mixed | 15.5 | 176 |
| size of the image | 2.5 GB | 52 MB |

All measurements, and how they were made: [docs/performance.md](docs/performance.md)

## License

MIT. See LICENSE and THIRD_PARTY.md. The fonts that are part of the program, Liberation (SIL OFL 1.1) and DejaVu Sans, have their own licences; the Adobe Glyph List data is BSD-3-Clause; the JPEG XR decoder is a port of jxrlib (BSD-2-Clause).
