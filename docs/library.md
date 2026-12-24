# Library

```rust
use mucraft::{Document, RenderOptions};

let doc = Document::open("file.pdf")?;
if doc.needs_password() {
    doc.authenticate("secret");
}
let page = doc.page(0)?;
let pix = mucraft::render::render_page(&page, &RenderOptions { zoom: 2.0, ..Default::default() })?;
let png = mucraft::codec::png::encode_png(pix.w as u32, pix.h as u32, 3, &pix.to_rgb(), 6);
std::fs::write("page.png", png)?;
let text = mucraft::text::extract_text(&page);
```

Rendering goes through the `render::device::Device` trait, the same idea as MuPDF's device model. You can implement it to get vector output or bounding boxes, or to do your own analysis.

## From C and other languages

`cargo build --release -p mucraft-capi` makes a shared and a static library (`target/release/libmucraft.so` and `libmucraft.a`, or what they are called elsewhere). All functions are in [`mucraft.h`](../crates/mucraft-capi/include/mucraft.h), which also says who frees what and how threads can be used.

```c
#include "mucraft.h"

MuDoc *doc;
MuPage *page;
MuPixmap *pixmap;
MuBuf png;
MuRenderOptions options;

if (mucraft_doc_open("letter.docx", NULL, &doc)) {
    fprintf(stderr, "%s\n", mucraft_last_error());
    return 1;
}
mucraft_render_options_init(&options);
options.zoom = 150 / 72.0f;
mucraft_page_open(doc, 0, &page);
mucraft_page_render(page, &options, &pixmap);
mucraft_pixmap_encode(pixmap, "png", 0, &png);
/* … png.data, png.len … */
mucraft_buf_free(&png);
mucraft_pixmap_free(pixmap);
mucraft_page_free(page);
mucraft_doc_free(doc);
```

`mucraft_run` takes files through the operations of the command line, by the same names and options: `{"op": "merge"}`, or a list of several. [`bindings/c/smoke.c`](../bindings/c/smoke.c) uses most of the functions; `tools/smoke.sh` builds and runs it.

`mucraft_doc_open_with` opens a document and asks its caller meanwhile: whether to go on, so that work can have a time limit, and for the files that a web page names, so that a page in memory has its style sheets, pictures and fonts.

## From Python

The package `mucraft` is made of that library and `ctypes`; its names are those of PyMuPDF where there is the same. It has [a repository of its own](https://github.com/portable-document-format/mucraft-python), which says more.

```python
import mucraft

with mucraft.open("letter.docx") as doc:
    print(doc[0].get_text())
    doc[0].get_pixmap(dpi=150).save("page.png")
    doc.apply("stamp-text", text="DRAFT", position="center")
    doc.save("draft.pdf")
```

## From C# and other languages of .NET

The package `MuCraft` is made of that library and `LibraryImport`, for .NET 8, 9, 10 and 11, also with Native AOT. It has [a repository of its own](https://github.com/portable-document-format/mucraft-csharp), which says more.

```csharp
using MuCraft;

using var doc = Document.Open("letter.docx");
Console.WriteLine(doc.GetText());
using (var page = doc[0])
using (var picture = page.Render(dpi: 150))
    picture.Save("page.png");
doc.Apply(new("stamp-text") { ["text"] = "DRAFT", ["position"] = "center" });
doc.Save("draft.pdf");
```

Both have a `test.sh` that tries them with the library built here, when they are beside this repository. A new function in `mucraft.h` raises `MUCRAFT_ABI_VERSION`, for they refuse a library that is older than they are.

## Releases

`tools/release.sh PLATFORM` makes in `dist/` an archive with the program, the shared library and `mucraft.h`. The workflow *Release*, which is started by hand, does this for Linux (glibc 2.28 and later, and musl), Windows and macOS, on x64 and arm64, and runs the smoke test on each (on Windows, a conversion). With `publish` it makes a release on GitHub of them. The packages for Python and .NET are made from these archives, in their repositories.

A library for Linux works with the glibc of the system that it was built in, and newer ones, so `tools/release.sh linux-x64` belongs in an old system, such as the image `quay.io/pypa/manylinux_2_28_x86_64`; it says so when it finds a newer glibc than 2.28. The program itself is static and runs everywhere.

## Source layout

```
crates/mucraft/src/
  pdf/      lexer, parser, objects, xref + repair, document, page, stream filters pipeline
  filter/   inflate/deflate, LZW, ASCII85/Hex, RunLength, predictors, CRC/Adler
  codec/    jpeg, jpx (JPEG 2000), jxr (JPEG XR), jbig2, ccitt, png, gif, bmp, tiff, webp, simd (vector kernels); a worker pool for decoding
  crypt/    hashes, ciphers, keys, the standard security handler (R2–R6), certificates, signatures and time stamps, the TLS client
  font/     sfnt (TrueType/OpenType), cff, type1, woff, encodings, glyph list, AFM, CMaps; shaping with OpenType rules; subsets
  raster/   paths, scan converter, stroker, pixmaps and compositing/blend modes
  render/   colour spaces, functions, shadings, images, PDF fonts, interpreter, draw device
  text/     text extraction device and layout
  output/   writing documents as PDF, SVG and images
  formats/  all other documents (`AnyDocument`): images, SVG, XPS, EPUB, Markdown, ZIP archives
    web/      HTML and CSS: the cascade, layout and pages
    office/   Word, Excel, PowerPoint, OpenDocument, iWork, Publisher, CorelDRAW, Visio and the older formats
    ps/       the PostScript interpreter
    palm/     Kindle and Palm books
  ops/      operations on PDF files, by the names that the command line, the server and `pipe` share
  ecma/     the JavaScript engine for web pages
  js/       the JavaScript interpreter for PDF forms and `mucraft run`
  util/     code pages, JSON, files, the HTTP client
crates/mucraft-cli/   the `mucraft` tool
crates/mucraft-alloc/ the allocator of the programs and of the library for C
crates/mucraft-capi/  the library for C: `include/mucraft.h` and its functions
bindings/c/  a test of that library
tools/    mkpdf.py (feature test PDFs), corpus.py (gets the test files), pixeldiff.py (pages against MuPDF and PDFium), fuzz.py, bench.py (speed against mutool), smoke.sh (the library for C), release.sh (what is released)
```
