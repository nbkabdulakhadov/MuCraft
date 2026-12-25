# Changelog

What users of MuCraft notice, newest first. The layout is that of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and version numbers follow [Semantic Versioning](https://semver.org/).

## [0.1.1] - 2026-12-25

There is a library for macOS in this release (code for Intel and Apple processors in one file), for Python and .NET too; v0.1.0 has the archive for macOS since 25 December, but not the packages.

### Added

- Operations of what MuPDF's tools do, for the server, the bindings and `stages`: `extract-images` and `extract-fonts` (mutool extract), `poster`, `verify` (the signatures as JSON), `ltv` (validation data for the signatures) and `show` (objects as text). `render` also makes WebP, PPM, PGM, PBM, PAM and SVG pages, and the text with its places as HTML, XHTML, stext and stext.json.

### Fixed

- Text that is drawn slanted or heavier, where a system has no italic or bold face, is italic or bold to readers: on macOS, italic Markdown came out as upright text.

### Changed

- Pages are drawn faster where MuPDF was faster. Over the 10 196 PDF files of the corpus (pages 1–3 at 150 dpi, one thread each) drawing takes 204 s where `mutool` takes 476 s (300 s before); MuCraft is slower on 33 files, by 0.5 s in all (313 files, by 33 s, before). Text comes out faster than `mutool`'s from every file (39 were slower).
- Less memory: JPEG pictures keep the planes of their components and make their rows as they are drawn, images are kept for later pages from their second use on, turned scans are drawn without copies of all their pixels, the allocator keeps fewer freed blocks and large pictures are read in smaller bands. Over the same files MuCraft takes less memory than `mutool` in all, and more on 78 files (696 before). A document of 100 000 pages takes 134 MB to draw a page from (295 MB before; `mutool` 132 MB).
- `info`, `draw`, `text`, `convert` and `bench` map PDF files of 8 MB and more instead of reading them.

## [0.1.0] - 2026-12-24

The first release. Details of each part are in [docs/features.md](docs/features.md).

### Added

**PDF**

- Reading of PDF 1.0 to 2.0, with repair of damaged ones, passwords (RC4, AES-128, AES-256) and all stream filters and image formats (JPEG, JPEG 2000, JBIG2, CCITT, Flate, LZW, Brotli).
- Drawing with transparency groups, all blend modes, soft masks, shadings, patterns, overprint, layers, annotations and ICC colours; CMYK looks as in other viewers without a profile of the system.
- Text of pages, also with its places, as HTML, XML, JSON or Markdown.
- Character maps for Chinese, Japanese and Korean as part of the program, and substitutes for fonts that are not in the file.
- Pages as PNG, JPEG, WebP, PPM, SVG, CBZ and PDF.

**Changing PDF files**

- `clean`, `merge`, `split`, `select`, `delete`, `insert`, `rotate`, `crop`, `poster`, `overlay`, `compose`, with bookmarks, form fields and page labels kept.
- `stamp-text`, `stamp-image`, `stamp-pdf`, `annotate`, `redact`.
- `set-metadata`, `set-bookmarks`, `attach`, `encrypt`, `decrypt`, and their opposites.
- `optimize`, `convert-colors`, `flatten-transparency`, `flatten-form`; linearized files and object streams.
- Forms: listing, filling with the scripts of the document, new fields.
- `pipe`: several operations in turn.
- Signatures: signing with RSA, ECDSA and Ed25519 keys, visible or not; verification with chains, revocation (OCSP, CRL) and time stamps; long-term validation.

**Other documents, drawn and converted to PDF**

- Word, Excel and PowerPoint, the formats of today and those since version 2 of Excel, 6 of Word and 95 of PowerPoint; charts, SmartArt, equations; documents with a password; RTF, CSV, DIF, SYLK, dBASE.
- OpenDocument and OpenOffice.org 1; StarOffice 3 to 5 with StarMath; the Unified Office Format of China, versions 1 and 2.
- Apple Keynote, Pages and Numbers with their comments and the categories of tables.
- WordPerfect, Lotus Word Pro and 1-2-3, Quattro Pro, Microsoft Works, ClarisWorks and AppleWorks 1 to 6, MacWrite, Windows Write, Word for DOS, Text602, Pocket Word, Pocket Excel, AbiWord, Hangul (HWP 3 and 5, HWPX).
- Visio, AutoCAD DXF, CGM, metafiles of Windows, OS/2, the Macintosh and WordPerfect; Microsoft Publisher with text around pictures and text art along an arch; CorelDRAW 6 to 2020 and CMX with patterns, textures and transparency.
- PostScript and EPS, XPS, SVG with filter effects, MathML.
- EPUB, FictionBook, Kindle, Mobipocket and Palm books, comic books.
- HTML as browsers print it: CSS with flexible boxes, grids, `@page` with boxes in the margins, web fonts, and scripts with DOM, `fetch`, modules and Canvas 2D. Markdown and plain text.
- Images of more than twenty kinds, WebP and JPEG XR among them.
- Shaping of Arabic, Indic, South East Asian and other scripts with OpenType rules, in all documents.
- Office documents as Markdown.

**Server**

- [mucraft-server](https://github.com/portable-document-format/mucraft-server), in a repository of its own: the routes and fields of Gotenberg 9 for web pages, office documents and operations on PDF files, with a warning for unknown form fields (`--api-strict-fields`: refused), webhooks, `downloadFrom`, results in S3 buckets, Basic and OpenID Connect sign-in, health and version routes.
- Web pages by URL: a TLS 1.3 client, cookies, headers, rules for what may be loaded, conditions to wait for.

**Scripts and tools**

- `run`: JavaScript that opens, reads, draws, changes and saves documents.
- `show`, `pages`, `info`, `extract`, `js` and `bench`.
- Tests against 10 115 real PDF files with MuPDF and PDFium, a golden test of 300 documents, and fuzz targets.

**Fonts**

- Liberation and DejaVu Sans are part of the program: text shows on systems without any fonts, too.

**For other languages**

- A C library with `mucraft.h`: opening, drawing, text, search and conversion of documents, and all operations on PDF files, with progress and cancelling.
- A Python package with the names of PyMuPDF, made of that library and `ctypes`: [mucraft-python](https://github.com/portable-document-format/mucraft-python).
- A NuGet package for .NET 8, 9, 10 and 11, with spans over the memory of the library: [mucraft-csharp](https://github.com/portable-document-format/mucraft-csharp).
- Opening can be stopped, also after a time; the program hands over the files that a web page names; pages can look as on a screen.

**Packages**

- `tools/release.sh` and a workflow started by hand make archives with the program and the library for Linux (glibc 2.28 and later, and musl), Windows and macOS.
- A Docker image of the server for x64 and arm64: one static file, fonts and certificates, `FROM scratch`.

### Not included

- PDF/A, PDF/UA and tagged output, OCR, PDF to Word, Excel or PowerPoint.
- TLS 1.2 and older.

[0.1.0]: https://github.com/portable-document-format/MuCraft/releases/tag/v0.1.0
