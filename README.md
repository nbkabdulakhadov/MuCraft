<p align="center"><img src="assets/logo.png" alt="MuCraft logo" width="240"></p>

# MuCraft

A fast PDF parsing, rendering and text-extraction library and command-line tool, written in Rust and licensed under **MIT**.

MuCraft aims to be a permissively licensed alternative to MuPDF, with comparable rendering quality and speed. It is a **clean-room implementation**: it was written from the public specifications (ISO 32000, ITU-T T.81/T.4/T.6/T.88/T.800, the Adobe Type 1/CFF/Type 2 specs, OpenType). No MuPDF code was read, translated or decompiled. MuPDF is AGPL-3.0, so a port of its code could not be released under MIT. The `mutool` binary was only run as a black box, to compare output and timings.

The library has **no dependencies** beyond `std`.

## Features

**Document structure**
- Lexer and parser for the full object syntax.
- Classic xref tables, xref streams, hybrid files, incremental updates and object streams.
- Lazy, thread-safe object cache. `Document` is `Send + Sync`, so pages can render in parallel.
- Broken files are repaired by scanning for `obj` definitions, trailers and object streams, and by recovering a missing catalog. Wrong stream `/Length` values are recovered.
- Standard security handler, revisions 2–6: RC4 40/128, AES-128 and AES-256. User and owner passwords, crypt filters and `/Identity`.
- Page tree with inherited attributes, MediaBox/CropBox, `/Rotate` and UserUnit.

**Filters and codecs**
- Stream filters: Flate (fast inflate), LZW, ASCIIHex, ASCII85, RunLength, and TIFF/PNG predictors.
- JPEG decoder: baseline, extended 8/12-bit and progressive; restart markers; any sampling factors; Adobe/YCCK; reduced-size DC-only decoding. SIMD IDCT, upsampling and colour conversion (SSE2, SSSE3 and AVX2 chosen at run time; NEON for the float kernels on AArch64). Huffman decoding runs ahead of the IDCT, which worker threads do, and the output rows are assembled on all cores.
- JPEG 2000 decoder: JP2 and raw codestreams, all 5 progression orders, tiles, precincts, layers, every code-block style, 5/3 and 9/7 transforms, RCT/ICT, palettes and alpha. Code blocks are decoded on all cores. The wavelet lifting is vectorised and runs in parallel, as do the colour transform and sample conversion.
- JPEG XR (HD Photo) decoder, ported from Microsoft's jxrlib: spatial and frequency order, tiles (soft and hard), all subband modes and trimmed flexbits, both operator sets, overlap 0–2, 4:2:0/4:2:2/4:4:4, gray, CMYK and N-channel, interleaved and planar alpha, premultiplied formats, windowing and orientation. Every pixel format decodes to 8 bits as jxrlib's converters do: 16-bit, fixed point, half and float (linear scRGB to sRGB), RGBE, 555/565/101010 and black-and-white. The output was checked byte for byte against jxrlib's decoder across its encoder's options and pixel formats.
- JBIG2 decoder: generic regions (arithmetic templates 0–3 with TPGDON, and MMR), refinement, symbol dictionaries and text regions (arithmetic and Huffman, including refinement/aggregate symbols), patterns and halftones, custom tables.
- CCITT G3/G4 fax decoder.
- PNG encoder, plus a deflate encoder.

**Fonts**
- TrueType/OpenType, including collections and composite glyphs.
- CFF and CID-keyed CFF with Type 2 charstrings.
- Type 1 (PFA/PFB/raw), with flex, seac and hint replacement.
- Type 3 fonts.
- Simple fonts: encodings, Differences, symbolic TrueType cmap rules and `/Widths`.
- Composite fonts (Type 0): embedded and predefined CMaps, CIDToGIDMap, W/W2/DW, vertical writing.
- ToUnicode, and the Adobe Glyph List for name-to-Unicode mapping.
- Non-embedded fonts fall back to system substitutes (URW base35, Liberation, DejaVu), with glyphs stretched to match the PDF widths. Non-embedded CJK CID fonts get a system CJK font for their collection (Adobe-Japan1/GB1/CNS1/Korea1: Noto CJK faces, Droid Sans Fallback, WenQuanYi, IPA, Un, Windows and macOS fonts; serif or sans by name and flags; `$MUCRAFT_CJK_FONT` overrides), reached through the collection's CID-to-Unicode table (poppler-data `cidToUnicode` or the `-UCS2` CMaps), with vertical forms for vertical writing; text without a ToUnicode map is extracted through the same tables.

**Rendering**
- Anti-aliased rasterizer that accumulates exact signed area, with non-zero and even-odd fill rules.
- Stroker with all line joins and caps, dashes and miter limits, applied in user space so that skewed transforms are correct.
- Clipping with a rectangle fast path and anti-aliased masks; clipping to text and to stencil masks.
- Glyph cache with quarter-pixel sub-pixel positioning.
- Images: all bit depths, Decode arrays, Indexed/Separation/DeviceN/Lab colour spaces, stencil masks, colour-key masks, SMask, bilinear and box-filter scaling.
- Shadings: types 1–7. Function, axial and radial shadings are evaluated per pixel; mesh and patch shadings are drawn as Gouraud triangles.
- Tiling patterns (coloured and uncoloured) and shading patterns.
- Transparency: constant alpha, all 16 blend modes, isolated and non-isolated transparency groups (the backdrop is removed again through the group's own alpha) and knockout groups (each element is composited with the initial backdrop and merged by its shape), and luminosity and alpha soft masks with transfer functions.
- Overprint simulation (`draw --overprint`, on by default for pages that turn overprint on, as mutool does): CMYK inks are tracked per pixel; overprinted DeviceCMYK colours paint only their own channels (only the nonzero ones with OPM 1, so overprinted white vanishes), process separations only their channel, and spot colours print over the process inks through their CMYK equivalents.
- Optional content (OCGs/OCMDs), annotation appearance streams and inline images.
- ICC colour management: matrix/TRC, gray TRC and LUT profiles (mft1, mft2, mAB) with XYZ or Lab connection spaces, relative colorimetric intent with black point compensation. Embedded ICCBased profiles are honoured. DeviceCMYK uses the document's output intent profile (/OutputIntents /DestOutputProfile, as in PDF/X), else `$MUCRAFT_CMYK_ICC` or an installed system CMYK profile (Ghostscript/colord); without one, a SWOP-like approximation is used. /DefaultGray, /DefaultRGB and /DefaultCMYK resources replace the device spaces.

**Other document formats**
- `AnyDocument` opens files by content and renders them through the same device model as PDF; the CLI's `info`, `draw`, `text` and `bench` accept them directly.
- Word documents (`.docx`), laid out on their own pages: page sizes, margins, columns and sections (with breaks and balancing); headers and footers for first, even and other pages, with page numbers; styles, themes, toggling and automatic colours; lists in all numbering formats; tabs with leaders, justification, line spacing, borders and shading; widow control and paragraphs kept together; tables with conditional styles, merged cells, vertical text, rows that go over pages and repeated headings; footnotes and endnotes; pictures and shapes in the line or floating, with text around them, drop capitals and frames; DrawingML shapes (all presets, custom geometry, gradients, groups, text boxes), VML, and equations (Office Math). Metafiles (WMF, EMF), as equation editors leave them, are drawn as vectors. Right-to-left text is ordered and Arabic letters are joined. Fonts are found by name, else replaced by ones with the same metrics (Carlito, Caladea, Liberation); `MUCRAFT_FONTS` names more font directories.
- Presentations (`.pptx`): slides with their layouts, masters and themes; placeholders that inherit place, text styles and bullets; shapes, groups, connectors with arrow heads, gradients, pictures with crops; tables with their styles; columns and vertical text; SmartArt from its drawing.
- Spreadsheets (`.xlsx`), divided into pages as they are printed: paper, margins, scaling and fitting to pages, print areas, repeated titles, page breaks, headers and footers, grid lines; column widths in characters, automatic row heights; all number formats and dates; fonts, fills, borders, merged and turned cells, wrapping, text that runs over empty cells; conditional formats (colour scales, bars, icons, rules with formulas) and table styles; pictures, shapes and charts. Formulas saved without their results are worked out (about 170 functions). Pages are made when they are drawn, so long sheets open quickly.
- Charts in documents of all three kinds: columns and bars (also stacked and to 100 %), lines, areas, pies, rings, scatter, bubble and radar charts, combinations and second axes, with titles, legends, data labels, logarithmic scales and number formats.
- SVG: shapes, path data with arcs, transforms, presentation attributes and simple CSS (`<style>`, `style=`), linear/radial gradients (units, transforms, href'd stops), patterns (units, content units, viewBox, `patternTransform`, href inheritance; for fill and stroke), markers (start/mid/end, `orient` auto and auto-start-reverse, `markerUnits`, viewBox, refX/refY), masks (luminance or alpha, units, content units), filter effects rendered offscreen (feGaussianBlur, feOffset, feFlood, feColorMatrix, feComposite, feMerge, feBlend, feDropShadow, feMorphology, feComponentTransfer, feTile, feImage, feConvolveMatrix, feTurbulence, feDiffuseLighting and feSpecularLighting with distant/point/spot lights; named results, subregions, linearRGB, `href` inheritance, BackgroundImage via `enable-background`), `use`/`defs`/`symbol`, clip paths, group opacity, dashed strokes, text with system fonts (text chunks anchored as a whole, per-character x/y/dx/dy, collapsed whitespace across tspans), and data-URI images. Checked against Chrome: mean pixel differences of 0.2–2.4 on the test drawings.
- EPUB 2/3: container and OPF spine, XHTML chapters and a reflow engine. CSS: linked (with `@import`), embedded and inline style sheets; selectors with the descendant, child, adjacent and sibling combinators, classes, ids, attribute selectors (`=`, `~=`, `|=`, `^=`, `$=`, `*=`), structural pseudo-classes (`:first-child`, `:nth-child(an+b)`, `:last-of-type`, `:not()`, `:lang()`, …), specificity and `!important`, `@media` (screen); `::before`/`::after` generated content (strings, `attr()`, quotes). CSS box model: margins (with collapsing and `auto` centring), padding, borders (solid/dashed, per side), backgrounds, `width`/`min-width`/`max-width`/`height`, page breaks before/after. `display` block, inline, list-item, inline-block, flex, grid and none. Floats for any box (shrink-to-fit or sized, stacking below earlier floats) with text wrapping and `clear`; inline blocks on the baseline. Flexible boxes: row/column (and reversed), wrapping, `flex-grow`/`-shrink`/`-basis`, `order`, `justify-content`, `align-items`/`align-self` with stretching, gaps. Grids: `grid-template-columns` with lengths, percentages, `fr`, `auto`, `minmax()`, `fit-content()` and `repeat()` (also auto-fill), auto-placement with column and row spans, `grid-column`/`grid-row`/`grid-area` lines, gaps, item alignment. Tables: rows in thead/tbody/tfoot, captions, `colspan`/`rowspan`, automatic column widths from minimum and preferred cell widths (CSS 2.1 §17.5.2), `width`, `border`/`cellpadding`/`cellspacing` attributes, `border-collapse`, cell backgrounds and vertical alignment, rows kept whole across pages. Also font weight/style/size/family, colour, underline, text-align incl. justify, text-indent, line-height, visibility; headings, inline bold/italic/monospace/sub/sup/links, ordered and unordered lists with hanging markers and `list-style-type` (decimal, alphabetic, roman, none, …), blockquotes, preformatted text, rules, sized images, `data:` images; word wrapping with glyph-accurate widths, font fallback for missing glyphs, pagination on A5 pages, each chapter on a new page, text extraction (table and flex rows as tab-separated lines).
- HTML files (`.html`, `.xhtml`, or detected by content), laid out by the same engine: a tolerant HTML parser (encodings from BOM, XML declaration or `<meta charset>` with a Windows-1252 fallback; named and numeric character references; void and raw-text elements; optional end tags of paragraphs, list items, table parts and options; implicit `html`/`head`/`body`), linked style sheets and images read next to the file.
- FictionBook 2 (`.fb2`, `.fb2.zip`): sections (top-level ones on new pages), titles, subtitles, epigraphs, poems and stanzas, citations, text authors, emphasis/strong/strikethrough, tables, embedded images and cover pages, notes bodies; converted to HTML with a FictionBook style sheet.
- XPS (OpenXPS/MS XPS): package and fixed-document structure, Canvas/Path/Glyphs, the abbreviated geometry syntax and PathGeometry (including arcs), solid/linear/radial/image and visual brushes (Viewbox to Viewport, TileMode None/Tile/FlipX/FlipY/FlipXY, brush transforms and opacity; images in JPEG, PNG, TIFF or HD Photo; visuals from resources or inline), transforms, clips, opacity, static resources (local and remote dictionaries), embedded and obfuscated fonts, italic simulation, text extraction.
- Images as documents: JPEG, PNG (all colour types, bit depths, Adam7, transparency), TIFF (none/LZW/Deflate/PackBits/CCITT/JPEG, strips and tiles), JPEG 2000, JPEG XR, JBIG2, GIF (87a/89a: LZW, interlacing, transparency, animation frames composited with their disposal methods, one page per frame), BMP (OS/2 1.x/2.x and Windows V1–V5 headers; 1/2/4/8/16/24/32 bits; palettes, bit-field masks with alpha, RLE4/RLE8, embedded JPEG/PNG; bottom-up and top-down). Comic-book archives (CBZ/ZIP of images, natural page order). Own ZIP reader (stored/deflate, ZIP64).

**Converting to PDF**
- `convert` writes any document that can be opened as a PDF file. Text stays text: fonts are embedded with the glyphs in use (TrueType and CFF with their hinting, Type 1 as CFF) and a Unicode map, so it can be searched and copied. Paths, gradients, masks and transparency groups stay vectors. JPEG, JPEG 2000 and plain PNG files are kept byte for byte; other images are compressed without loss, black and white ones with one bit per pixel. Links, headings (as bookmarks), title and author are carried over. Pages are written on all cores, and the file is the same whatever their number.

**Writing and editing**
- PDF writer: copies objects from one or more documents with renumbering and garbage collection, writes a fresh unencrypted file, optionally decompressing (generic filters only; image codecs are kept) or Flate-compressing streams. `-O` packs the objects into compressed object streams with a cross-reference stream; `-L` writes a linearized file (fast web view: linearization dictionary, first-page cross-reference section, catalog and first page first, then the other pages, shared objects and the rest, with page offset, shared object and outline hint tables; checked with qpdf's `--check-linearization`).
- `clean`: rewrite a file, optionally keeping only some pages; removes encryption.
- `merge`: build a new document from page ranges of several files (inherited attributes are made explicit; links to dropped pages become null).
- Forms (AcroForm): list fields with fully qualified names, values and options; fill text, choice, check box and radio fields, regenerating text appearances (DA font/size/colour, quadding, /MK background and border) and switching button appearance states.
- Incremental saving: changed and new objects are appended after the untouched original bytes with a new cross-reference section (a table or an xref stream, matching the file) linked by `/Prev`; objects of encrypted files (RC4, AES-128, AES-256) are encrypted with the file key. `fill` saves this way by default, so existing signatures stay valid (in signed documents the catalog and form dictionary are left unchanged); `-g` rewrites the whole file instead.
- Redaction (`redact`): applies Redact annotations, the occurrences of search strings (`-s`, case-insensitive `-S`) and given rectangles. Glyphs whose centre lies in an area are removed from the content streams (the remaining text keeps its positions, through TJ adjustments), marked-content `ActualText`/`Alt` over removed text is dropped, images lose the covered pixels (or are removed: `-i`), line art can be removed when covered or touched (`-l`), form XObjects are filtered recursively as copies, and annotations and form fields over the areas are removed. Boxes (the /IC colour, else black) and overlay text are drawn over the areas. The file is always rewritten, so no earlier revision keeps the removed content. `-m` only adds Redact annotations for review; scripts can call `doc.applyRedactions()`.

**Digital signatures**
- `verify`: finds signature fields and checks each one: byte-range coverage, the CMS/PKCS#7 message digest (adbe.pkcs7.detached, adbe.pkcs7.sha1, ETSI.CAdES.detached; SHA-1/256/384/512), and the signer's RSA PKCS#1 v1.5, RSASSA-PSS, ECDSA (P-256, P-384, P-521) or Ed25519 signature over the signed attributes; adbe.x509.rsa_sha1 too. RFC 3161 signature time stamps and document time stamps (ETSI.RFC3161) are verified (TSA signature, message imprint, TSA certificate). The signer certificate's path is built through the embedded and DSS certificates to a trust anchor (the system CA bundle and `-t` files), checking signatures, validity at the time-stamped time, and CA flags. Every certificate on the path is checked for revocation with OCSP responses (issuer- or delegate-signed) or CRLs from the document security store or the CMS revocation-info attribute, or fetched online with `-o`. Later incremental updates are classified (form filling, signatures, annotations, validation data, other) and checked against certification (DocMDP P=1/2/3) permissions.
- `sign`: signs an existing empty signature field or a new invisible or visible one (`-g PAGE:x0,y0,x1,y1`, with a generated appearance), as an incremental update, so earlier signatures stay valid. The `/Contents` is a detached CMS SignedData (adbe.pkcs7.detached) with content-type, signing-time, message-digest and ESS signing-certificate-v2 attributes and the certificate chain; SHA-256/384/512. Keys: PKCS#12 files (PBES2/AES or legacy 3DES/RC2/RC4 PBE, with the HMAC integrity check), PEM or DER certificates plus PKCS#1, SEC 1, Ed25519 or PKCS#8 keys (plain, PBES2 with AES/3DES/DES/RC2, PBES1, PKCS#12 PBE, or traditional encrypted PEM); RSA keys sign with PKCS#1 v1.5 or RSASSA-PSS (`--pss`), EC keys with deterministic ECDSA (RFC 6979), Ed25519 keys with EdDSA (RFC 8032). `--tsa URL` adds a signature time stamp, `--certify 1|2|3` makes a certification signature, `--ltv` adds a DSS with the certificates and OCSP/CRL data (PAdES B-LT); `timestamp --tsa URL` adds a document time stamp and `ltv` adds validation data to an already signed file. A small HTTP client talks to TSAs, OCSP responders and CRL servers (plain HTTP, as these services use). `tools/signtest.sh` checks the output with mutool, poppler's pdfsig and `openssl cms -verify`; `tools/pkitest.sh` runs a local CA, OCSP responder and TSA.
- Own DER reader/writer, big-integer (Montgomery), elliptic-curve, Ed25519, DES/3DES, RC2, SHA-1/2, HMAC, PBKDF2 and PKCS#12 key-derivation code; no external crypto. Private-key operations run in constant time: fixed-width Montgomery arithmetic with masked reductions and table scans, RSA with blinding and CRT, ECDSA and Ed25519 scalar multiplication by Montgomery ladders over complete addition formulas.

**JavaScript**
- A JavaScript interpreter (ES2023 language) with a step limit: `let`/`const` with block scoping and TDZ, arrow functions, classes (`extends`/`super`, fields, static blocks, private `#` members and `#x in o`), getters/setters and property attributes (`defineProperty`), destructuring, default and rest parameters, spread, template and tagged literals, optional chaining, `??` and logical assignment, labels, `for-of`, generators (`yield*`), `async`/`await`, async generators and `for await`, Symbols and the iteration protocol, BigInt; promises with a microtask queue and timers on a virtual clock; `Map`/`Set`/`WeakMap`/`WeakSet`, `Reflect`, `JSON` (replacer, reviver, `toJSON`); regular expressions (own backtracking engine: named groups, lookahead and lookbehind, backreferences, `\p{…}`, flags `dgimsuy`); `Date` with the system time zone (TZif files and POSIX TZ rules); the usual `String`, `Number`, `Array` (generic over array-likes), `Object`, `Function`, `Math` and error built-ins.
- PDF integration: lists all scripts (document-level name tree, open action, page/annotation/field actions). `fill` runs keystroke (commit) and validation scripts on the typed values (rejecting or normalising them), calculation scripts in `/CO` order and format scripts, and shows the formatted values in the appearances. Acrobat API: `Doc` (`getField`, `numFields`, `getNthFieldName`, `numPages`, `info`, `resetForm`, …), `Field` (`value`, `type`, flags, items, check boxes, `getArray`, …), `event`, `app`, `util` (`printf`, `printd`, `scand`, `printx`), `color`, and the AF functions for numbers, percentages, dates, times, special formats (zip, phone, SSN) and ranges. Outside forms: annotations (`getAnnots`, `addAnnot`, `setProps`, `destroy`, appearance streams for the common types, `flattenPages`), links, optional content groups (state, initial state, locking, intents, order), bookmarks (`bookmarkRoot`, `createChild`, `insertChild`, `remove`, `execute`), embedded files (`dataObjects`, `getDataObjectContents`, `createDataObject`, …, with `util.streamFromString`/`stringFromStream`), page boxes, rotation and labels, words with their quads (`getPageNthWord`, `getPageNthWordQuads`), new, deleted and moved pages, templates (`spawnPageFromTemplate`), text watermarks, document information and XMP metadata; what scripts change is saved by `fill` and by `js -r -o`. Calls that need a viewer, the network, other files or a media player (printing, mail, submitting, URLs, SOAP, `Net.HTTP`, media, search, menus) are logged and do nothing.

**Text extraction**
- A device that collects characters with their positions and Unicode values.
- Layout into lines and blocks, with space insertion.

## Build

```sh
cargo build --release
./target/release/mucraft --help
```

## Command line

```sh
mucraft info  file.pdf                      # version, metadata, encryption, page sizes
mucraft draw  -r 150 -o page%d.png file.pdf 1-3,N
mucraft draw  -F txt file.pdf               # text to stdout
mucraft draw  -T 8 -r 300 -o p%d.png big.pdf   # on 8 threads (default: all cores)
mucraft convert -o out.pdf letter.docx       # any document as PDF (default: letter.pdf)
mucraft text  -p secret encrypted.pdf
mucraft bench -r 150 -n 3 file.pdf          # rendering benchmark
mucraft clean -z in.pdf out.pdf 1-10        # rewrite (compressed), first 10 pages
mucraft clean -L -z in.pdf web.pdf          # linearized (fast web view); -O: object streams
mucraft merge -o all.pdf a.pdf b.pdf 2-5 c.pdf N
mucraft form  form.pdf                      # list fields
mucraft fill  form.pdf filled.pdf name=Ali agree=Yes city=Samarkand   # incremental update (-g: rewrite)
mucraft verify -t ca.pem signed.pdf        # check signatures and certificate trust (exit code 3 if invalid)
mucraft sign  -c me.p12 -P pass -r "Approved" in.pdf signed.pdf   # sign (or -c cert.pem -k key.pem)
mucraft sign  -c me.p12 -P pass --tsa http://tsa.example/ --ltv in.pdf ltv.pdf   # time-stamped, with validation data
mucraft verify -o signed.pdf                # also check revocation online
mucraft js    -r form.pdf                   # list (or with -r run) the document's JavaScript
mucraft js    -r in.pdf -o out.pdf          # run it and save what the scripts changed
mucraft redact -S "John Smith" -a 2:72,600,300,640 in.pdf out.pdf  # remove text, images and line art under the areas
mucraft redact -m -s SECRET in.pdf marked.pdf   # mark for review; `mucraft redact marked.pdf out.pdf` applies the marks
```

## Library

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

## Layout

```
crates/mucraft/src/
  pdf/      lexer, parser, objects, xref + repair, document, page, stream filters pipeline
  filter/   inflate/deflate, LZW, ASCII85/Hex, RunLength, predictors, CRC/Adler
  codec/    jpeg, jpx (JPEG 2000), jxr (JPEG XR), jbig2, ccitt, png, gif, bmp, tiff, simd (vector kernels); a worker pool for decoding
  crypt/    MD5, SHA-2, RC4, AES, standard security handler (R2–R6)
  font/     sfnt (TrueType/OpenType), cff, type1, encodings, glyph list, AFM, CMaps
  raster/   paths, scan converter, stroker, pixmaps and compositing/blend modes
  render/   colour spaces, functions, shadings, images, PDF fonts, interpreter, draw device
  text/     text extraction device and layout
  output/   writing documents as PDF
crates/mucraft-cli/   the `mucraft` tool
tools/    mkpdf.py (feature test PDFs), compare.py (pixel comparison against a reference renderer), bench.py (speed against mutool)
```

## Quality and speed

These numbers come from tools/compare.py, which compares MuCraft against `mutool draw` on the test corpus at 72–100 dpi:
- The mean absolute pixel difference is between 0.01 and 3.2 out of 255.
- Most of the remaining difference comes from anti-aliasing and from fonts that were substituted.
- Lossless JPEG 2000 decodes bit-exactly against OpenJPEG.
- JPEG output is within ±3 of libjpeg.

### Speed against MuPDF

`tools/bench.py` times both command-line tools in the same way: the whole process, from start to exit, with every page written to a real file (in memory, so the disk is not measured). Each number is the best of 7 or 9 runs, in milliseconds, on an Intel Core Ultra 7 265KF (20 cores). Lower is better.

- **MuPDF**: `mutool draw` 1.29.0, which uses one thread unless told otherwise.
- **MuCraft, 1 thread**: `mucraft draw -T 1`, the like-for-like comparison.
- **MuCraft**: `mucraft draw` as it comes, on all cores.

MuPDF's own threads (`-P`, `-T 8` or `20` with bands of 64 or 128 rows) were tried on eleven of these cases. They helped with scans (G4: 371 → 119 ms at best), with data.pdf (27 → 18 ms) and a little with PNG output (8–12 % on two of three files), and made the other documents slower, so the tables show its default.

PDF pages at 150 dpi:

| document | pages | PPM: MuPDF | MuCraft, 1 thread | MuCraft | PNG: MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|---|---|---|---|
| RELEASE-NOTES | 206 | 510 | 481 | 91 | 4698 | 1231 | 113 |
| improvingDisassembly | 111 | 124 | 87 | 17 | 593 | 182 | 21 |
| manual | 93 | 191 | 181 | 45 | 1988 | 472 | 51 |
| rfbproto-3.8 | 43 | 114 | 103 | 26 | 885 | 207 | 30 |
| introduction | 21 | 69 | 56 | 15 | 275 | 105 | 25 |
| shared-mime-info-spec | 19 | 62 | 57 | 16 | 442 | 132 | 19 |
| data | 4 | 28 | 20 | 10 | 93 | 30 | 10 |
| test_document | 2 | 19 | 6.1 | 4.8 | 46 | 8.1 | 4.5 |
| default-testpage | 1 | 41 | 23 | 23 | 59 | 27 | 24 |
| form_english | 1 | 45 | 16 | 16 | 61 | 20 | 17 |
| form_russian | 1 | 24 | 12 | 11 | 42 | 15 | 12 |
| qoi-specification | 1 | 14 | 7.5 | 7.5 | 41 | 16 | 8.4 |

Text of the same documents (`-F txt`): 1.4–2.8 times as fast as MuPDF (RELEASE-NOTES 78 ms against 110, manual 15 against 29), except data.pdf, where the two are about equal (4.8 against 5.0 ms).

Scanned A4 pages in PDF, generated for the test, at 150 dpi to PPM:

| pages hold | pages | MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|---|
| CCITT G4, 600 dpi | 8 | 364 | 129 | 29 |
| CCITT G4 stencil mask, 600 dpi | 8 | 397 | 138 | 32 |
| JPEG grey, 300 dpi | 8 | 310 | 172 | 38 |
| JPEG colour, 300 dpi | 8 | 575 | 263 | 62 |
| Flate colour, 300 dpi | 3 | 305 | 172 | 70 |
| colour with a soft mask, 300 dpi | 4 | 527 | 253 | 81 |
| JPEG 2000, 300 dpi | 4 | 1124 | **1263** | 400 |

Image files of 3000×2000 pixels to PPM:

| image | MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|
| JPEG 4:2:0 | 74 | 39 | 28 |
| JPEG 4:4:4 | 88 | 48 | 39 |
| JPEG progressive | 101 | 66 | 59 |
| JPEG greyscale | 47 | 26 | 22 |
| PNG | 168 | 71 | 71 |
| TIFF, LZW | 144 | 68 | 23 |
| TIFF, Deflate | 115 | 52 | 20 |
| JPEG 2000, 9/7 | 185 | **208** | 49 |
| JPEG 2000, 5/3 lossless | 995 | **1270** | 146 |

Office documents cannot be compared page by page: `mutool` pours their text onto A5 pages, while MuCraft lays them out on the document's own pages, as Word, PowerPoint and Excel print them, and so fills more and larger pages. The table gives the size of the PPM output beside the times (150 dpi):

| document | MuPDF: pages, MB | MuCraft: pages, MB | PPM: MuPDF | MuCraft, 1 thread | MuCraft | text: MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|---|---|---|---|---|
| long Word document | 365, 1188 | 643, 4199 | 658 | **1908** | 397 | 314 | 160 | 126 |
| Word contract | 16, 52 | 11, 69 | 35 | **40** | 13 | 10.2 | 6.7 | 5.1 |
| presentation | 2, 6.5 | 7, 47 | 6.6 | **18** | **9.5** | 2.7 | 2.3 | 2.7 |
| budget workbook | 3, 9.8 | 4, 26 | 14 | **15** | 8.4 | 9.2 | 3.2 | 3.4 |
| workbook fitted to pages | 3, 9.8 | 6, 39 | 21 | **23** | 9.7 | 15.0 | 3.2 | 3.2 |

Bold marks the cases where MuCraft is slower: JPEG 2000 on one thread, and Office pages on one thread (small presentations on all cores too).

A fuzzer, `examples/fuzz.rs`, mutates PDFs and renders them; it has run thousands of iterations with no panics.

## License

MIT. See LICENSE and THIRD_PARTY.md. The Adobe Glyph List data is BSD-3-Clause; the JPEG XR decoder is a port of jxrlib (BSD-2-Clause).
