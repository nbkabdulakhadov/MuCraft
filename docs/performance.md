# Quality and speed

`tools/pixeldiff.py` draws the first three pages of 10 115 real files at 72 dpi with MuCraft, MuPDF 1.28.6 and PDFium 159 and compares them: the test files of pdf.js and PDFium, files of US authorities (Govdocs1) and of the web (Common Crawl, spread over the programs that made them). `tools/corpus.py fetch` gets a third of the files, `tools/corpus.py fetch large` the rest.

Mean difference per pixel, out of 255, over the 21 100 pages that all three draw:

| pair | mean |
|---|---|
| MuCraft and MuPDF | 1.6 |
| MuCraft and PDFium | 3.5 |
| MuPDF and PDFium | 4.2 |
| MuCraft and the nearer of the two | 0.9 |

So MuCraft is nearer to each of the two than they are to each other. No file crashes or hangs. 113 pages (0.5 %) differ from both by more than 10 or are of another size, 48 of them because a font is not in the file and each program takes another one; they are listed in `tools/corpus/known.tsv`, and any other such page fails the check. Another 24 pages are of files that only one side opens: broken ones, and web pages with a name in .pdf, which MuPDF draws as web pages.

- Lossless JPEG 2000 decodes bit-exactly against OpenJPEG.
- JPEG output is within ±3 of libjpeg.

Word writes into a document how many pages it has. Of 271 documents of Govdocs1 (Word 6 to 2003) where that number can be right, 183 (68 %) have just as many in MuCraft, and 229 (85 %) are within one page or 5 %. Liberation fonts stood in for Times New Roman and Arial. Of 162 presentations (.ppt, .pptx) that say how many slides they have, 160 have as many pages; in the other two hidden slides are left out.

## Speed against MuPDF

`tools/bench.py` times both command-line tools in the same way: the whole process, from start to exit, with every page written to a real file (in memory, so the disk is not measured). Each number is the best of 7 or 9 runs, in milliseconds, on an Intel Core Ultra 7 265KF (20 cores). Lower is better.

- **MuPDF**: `mutool` 1.29.0, newer than its last release (1.28.7), which uses one thread unless told otherwise.
- **MuCraft, 1 thread**: `mucraft draw -T 1`, the like-for-like comparison.
- **MuCraft**: `mucraft draw` as it comes, on all cores.

MuPDF's own threads (`-P`, `-T 8` or `20` with bands of 64 or 128 rows) were tried on eleven of these cases. They helped with scans (G4: 371 → 119 ms at best), with data.pdf (27 → 18 ms) and a little with PNG output (8–12 % on two of three files), and made the other documents slower, so the tables show its default.

PDF pages at 150 dpi:

| document | pages | PPM: MuPDF | MuCraft, 1 thread | MuCraft | PNG: MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|---|---|---|---|
| RELEASE-NOTES | 206 | 536 | 400 | 93 | 4720 | 999 | 115 |
| improvingDisassembly | 111 | 123 | 67 | 17 | 594 | 218 | 23 |
| manual | 93 | 200 | 159 | 44 | 1954 | 373 | 56 |
| rfbproto-3.8 | 43 | 114 | 86 | 29 | 877 | 182 | 34 |
| introduction | 21 | 69 | 49 | 15 | 284 | 121 | 28 |
| shared-mime-info-spec | 19 | 62 | 44 | 14 | 445 | 106 | 23 |
| data | 4 | 28 | 18 | 9.9 | 94 | 35 | 10.9 |
| test_document | 2 | 18 | 6.2 | 4.9 | 46 | 11 | 6.8 |
| default-testpage | 1 | 41 | 11 | 10.7 | 59 | 18 | 14 |
| form_english | 1 | 44 | 16 | 16 | 63 | 20 | 19 |
| form_russian | 1 | 23 | 11 | 11 | 43 | 15 | 13 |
| qoi-specification | 1 | 14 | 5.9 | 6.1 | 43 | 18 | 8.0 |

Text of the same documents (`-F txt`) comes out 1.1–7.1 times as fast as from MuPDF on one thread (RELEASE-NOTES 69 ms against 109, manual 16 against 28, data.pdf, the closest, 4.2 against 4.7) and up to 9 times on all cores.

Merging files, and making them smaller without loss, on one core (`tools/bench.py -f merge,optimize`):

| task | MuPDF | MuCraft, 1 core | MuCraft |
|---|---|---|---|
| merging the 12 documents above | 38 | 28 | 22 |
| merging 25 files of the web | 41 | 26 | 23 |
| merging 48 files of the web, 32 MB | 81 | 61 | 52 |
| merging 34 papers of US authorities | 360 | 51 | 41 |
| merging 48 papers of US authorities, 31 MB | 158 | 151 | 116 |
| optimizing the 12 documents, all together | 122 | 60 | 37 |

Optimizing (`mucraft clean -O` against `mutool clean -gggg -Z -z -f -i`) is 1.3 to 2.4 times as fast for each of the documents, and 11 of the 12 results are smaller than MuPDF's or as small. MuCraft also keeps the tags of a merged document and its form fields, layers and attached files, which makes the last set the closest.

Scanned A4 pages in PDF, generated for the test, at 150 dpi to PPM:

| pages hold | pages | MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|---|
| CCITT G4, 600 dpi | 8 | 359 | 129 | 27 |
| CCITT G4 stencil mask, 600 dpi | 8 | 391 | 143 | 30 |
| JPEG grey, 300 dpi | 8 | 306 | 172 | 30 |
| JPEG colour, 300 dpi | 8 | 566 | 218 | 41 |
| Flate colour, 300 dpi | 3 | 306 | 148 | 61 |
| colour with a soft mask, 300 dpi | 4 | 525 | 244 | 67 |
| JPEG 2000, 300 dpi | 4 | 1116 | 627 | 125 |

Image files of 3000×2000 pixels to PPM:

| image | MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|
| JPEG 4:2:0 | 75 | 42 | 25 |
| JPEG 4:4:4 | 87 | 48 | 37 |
| JPEG progressive | 101 | 64 | 55 |
| JPEG greyscale | 47 | 31 | 20 |
| PNG | 170 | 73 | 70 |
| TIFF, LZW | 143 | 65 | 18 |
| TIFF, Deflate | 118 | 51 | 15 |
| JPEG 2000, 9/7 | 186 | 118 | 25 |
| JPEG 2000, 5/3 lossless | 1007 | 728 | 77 |

Office documents cannot be compared page by page: `mutool` pours their text onto A5 pages and leaves out pictures, charts, shapes and the borders of tables, while MuCraft lays them out on the document's own pages, as Word, PowerPoint and Excel print them, and so draws more, on larger pages. The table gives the size of the PPM output beside the times (150 dpi), and what a megabyte of it takes:

| document | MuPDF: pages, MB | MuCraft: pages, MB | PPM: MuPDF | MuCraft, 1 thread | MuCraft | ms/MB: MuPDF | MuCraft, 1 thread | text: MuPDF | MuCraft, 1 thread |
|---|---|---|---|---|---|---|---|---|---|
| long Word document | 365, 1188 | 643, 4199 | 616 | **1314** | 367 | 0.52 | 0.31 | 308 | 162 |
| Word document with 47 pictures | 251, 817 | 178, 1123 | 371 | **500** | 98 | 0.45 | 0.45 | 139 | 39 |
| Word contract | 16, 52 | 11, 69 | 37 | 32 | 12 | 0.70 | 0.46 | 10.3 | 5.3 |
| Word document in ten scripts | 1, 3.3 | 1, 6.3 | 10.5 | 6.6 | 6.3 | 3.2 | 1.0 | 6.0 | 2.7 |
| presentation | 2, 6.5 | 7, 47 | 5.9 | **16** | **8.3** | 0.91 | 0.33 | 2.4 | 1.8 |
| budget workbook | 3, 9.8 | 4, 26 | 14 | 11 | 6.9 | 1.4 | 0.44 | 8.6 | 2.7 |

Bold marks where MuCraft takes longer in all, because it fills several times as many pixels; for each megabyte that it draws it is never slower.

## The comparison that Artifex publishes

Artifex, who make MuPDF, compare it with other libraries in three tasks on eight files ([their documentation](https://pymupdf.readthedocs.io/en/latest/app1.html)): copying a file, extracting its text, and drawing every page at 150 dpi to PNG. The same files and tasks, in milliseconds for all eight:

| task | MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|
| copy | 932 | 559 | 261 |
| text | 3844 | 2129 | 604 |
| draw | 180 205 | 76 123 | 6546 |

MuCraft is the faster one on each of the eight files in each task, on one thread too.

Other tasks that MuPDF is known for, on those files and the documents of [py-pdf/benchmarks](https://github.com/py-pdf/benchmarks), all together:

| task | files | MuPDF | MuCraft, 1 thread | MuCraft |
|---|---|---|---|---|
| extracting images and fonts | 23 | 63.5 s | 33 s | 2.9 s |
| a watermark on every page | 15 | 2476 ms | 241 ms | 147 ms |
| making files smaller (what is left of their size) | 19 | 10.2 s (82.7 %) | 9.0 s (76.2 %) with `-s` | 0.5 s (81.2 %) with `-O` |

Each of the 19 files gets smaller than MuPDF makes it, both with `-s` and with `-O`. Extraction takes longer than MuPDF's on one file (3 ms against 6), where MuCraft finds 42 pictures inside page content that `mutool` leaves out.

The text that comes out is closer to the reference of those benchmarks than MuPDF's on all 15 documents that have one.

A fuzzer, `examples/fuzz.rs`, mutates PDFs and renders them; it has run tens of thousands of iterations over PDF and all other formats with no panics left.
