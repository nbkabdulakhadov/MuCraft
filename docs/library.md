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
  serve/    the HTTP server with the routes of Gotenberg
  ecma/     the JavaScript engine for web pages
  js/       the JavaScript interpreter for PDF forms and `mucraft run`
  util/     code pages, JSON, files, the HTTP client
crates/mucraft-cli/   the `mucraft` tool
tools/    mkpdf.py (feature test PDFs), corpus.py (gets the test files), pixeldiff.py (pages against MuPDF and PDFium), fuzz.py, bench.py (speed against mutool)
```
