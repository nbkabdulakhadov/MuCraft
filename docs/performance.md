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

Word writes into a document how many pages it has. Of 271 documents of Govdocs1 (Word 6 to 2003) where that number can be right, 186 (69 %) have just as many in MuCraft, and 230 (85 %) are within one page or 5 %. Liberation fonts stood in for Times New Roman and Arial. Of 162 presentations (.ppt, .pptx) that say how many slides they have, 160 have as many pages; in the other two hidden slides are left out.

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

### Every file of the corpus

`tools/perfile.py` gives each of the 10 319 PDF files of the corpus to both programs, one thread each, and says where MuCraft is slower (by 5 % and 2 ms) or needs more memory (10 % and 5 MB). Both made something of about 10 200 of them; the memory is that of all files added up (25 December):

| | MuPDF | MuCraft | MuCraft slower on | more memory on |
|---|---|---|---|---|
| drawing pages 1–3 at 150 dpi | 476 s, 415 GB | 204 s, 398 GB | 33 files, by 0.5 s in all | 78 files |
| the text of all pages | 149 s, 385 GB | 64 s, 386 GB | none | 6 files |

On 24 December, before the work of the next day, drawing took 300 s and was slower on 313 files (by 33 s) and needed more memory on 696; text was slower on 39. Several of the files that still take more memory have content streams of tens of megabytes, which MuCraft decodes whole (3500309: 45 MB).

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

## Speed against Gotenberg

`tools/loadtest.py` of [mucraft-server](https://github.com/portable-document-format/mucraft-server) sends the same requests to it and to Gotenberg 8.37.0, which prints web pages with Chromium and office documents with LibreOffice. Each server had the same four cores (the efficient ones of the processor above) and its default settings; the client ran on those cores too. The files are those that the Python, Go and C# clients of Gotenberg test with, and web pages made for the test. Every answer was checked to be a PDF file, and the first of each kind had as many pages from both.

*Image* is the program that the container image holds (built with musl; it was run outside of the container), *program* the ordinary Linux build. The first columns are the middle time of a request in milliseconds with one client, the others the requests answered in a second with 32 clients:

| task | Gotenberg, ms | MuCraft, image | MuCraft, program | Gotenberg, 1/s | MuCraft, image | MuCraft, program |
|---|---|---|---|---|---|---|
| web page: an invoice | 76 | 1.5 | 1.4 | 22 | 1921 | 2011 |
| web page with header, footer and a font, 3 pages | 109 | 6.8 | 6.5 | 18 | 476 | 494 |
| web page: a table of 2000 rows, 41 pages | 542 | 102 | 96 | 5.3 | 27 | 28 |
| Markdown | 108 | 6.8 | 6.3 | 18 | 466 | 490 |
| Word document, 2 pages | 89 | 5.4 | 5.0 | 8.8 | 642 | 666 |
| OpenDocument text with pictures | 105 | 2.5 | 2.5 | 7.7 | 1098 | 1145 |
| Excel workbook, 1 page | 69 | 0.7 | 0.7 | 11 | 4857 | 5184 |
| merging 10 PDF files | 14 | 3.2 | 2.4 | 234 | 696 | 760 |
| encrypting a PDF file | 19 | 7.9 | 7.3 | 205 | 495 | 525 |

All nine tasks mixed, 32 clients without a pause:

| | Gotenberg | MuCraft, image | MuCraft, program |
|---|---|---|---|
| time | 300 s | 200 s | 200 s |
| requests answered | 4974 | 36 037 | 37 903 |
| requests a second | 15.5 | 176 | 186 |
| middle time, 99 of 100 | 1134 ms, 6.4 s | 17 ms, 0.9 s | 16 ms, 0.8 s |
| failed | 0 | 0 | 0 |
| most memory | 1.4 GB | 0.46 GB | 0.75 GB |
| memory kept afterwards | 0.3 GB | 0.44 GB | 0.74 GB |

The same load for 120 s on four cores (25 December, the server and the clients on the same ones), with the program built in the same way: with the library of 0.1.0 it needed 0.40 GB at most and kept 0.38 GB afterwards, with that of today 0.26 GB and 0.17 GB, and it answered 159 requests a second where it answered 151. The container image has the library of 0.1.0 until it is built again.

500 requests at the same moment:

| | Gotenberg | MuCraft, image | MuCraft, program |
|---|---|---|---|
| an invoice: all answered after | 22.8 s | 0.5 s | 0.5 s |
| failed | 0 | 0 | 0 |
| a Word document: all answered after | 30.2 s | 1.1 s | 1.1 s |
| failed | 241, status 503 (time limit of 30 s) | 0 | 0 |

Large tasks, one at a time, each on a new server for MuCraft (program):

| task | Gotenberg | memory | MuCraft | memory |
|---|---|---|---|---|
| web page: a table of 20 000 rows, 401 pages | 6.8 s | 5.0 GB | 0.9 s | 0.5 GB |
| web page: a table of 100 000 rows, 2001 pages | fails after 25 s | 19.7 GB | 4.6 s | 2.3 GB |
| Word document of 1842 pages | 14.7 s | 0.4 GB | 0.37 s | 0.4 GB |
| one Word document 100 times, merged | 13.7 s | 0.3 GB | 0.15 s | 0.04 GB |
| merging 500 PDF files, 100 MB | 1.4 s | 0.4 GB | 0.26 s | 0.2 GB |

The image is 52 MB, that of Gotenberg 2.5 GB. The first web page after the start took 4 ms, with Gotenberg 1.8 s.

Both servers keep what pages load from other servers for later requests: a page with a font of Google and a picture of another site, which did not answer, takes 0.9 s the first time and then 0.19 s, with Gotenberg 0.3 s. The pages above were tested without such links.

Where MuCraft is behind:

- **Memory after the load.** Gotenberg went back to 0.3 GB; MuCraft keeps 0.4 to 0.7 GB for the requests to come.
- **What pages look like.** Chromium and LibreOffice know more of CSS and of old documents than MuCraft; this section is about speed only.

## Under stress, against MuPDF

`tools/stress.py huge` makes very large files. On one of the efficient cores, and MuCraft also on four:

| task | MuPDF | memory | MuCraft, 1 thread | memory | MuCraft, 4 cores |
|---|---|---|---|---|---|
| 100 000 pages: drawing the last page | 0.33 s | 132 MB | 0.08 s | 134 MB | 0.07 s |
| 100 000 pages: text of all | 36 s | 152 MB | 15.3 s | **161 MB** | 4.0 s |
| 100 000 pages: drawing 1000 pages | 1.2 s | 132 MB | 0.65 s | 133 MB | 0.25 s |
| 100 000 pages: optimizing | 6.2 s | 178 MB | 0.67 s | **405 MB** | 0.42 s |
| merging 1000 files of 10 pages | 3.6 s | 31 MB | 0.07 s | **57 MB** | 0.06 s |
| one page with a million paths | 120 s | 74 MB | 37 s | 77 MB | 38 s |
| one page with 500 000 lines of text | 4.7 s | 733 MB | 0.7 s | 73 MB | 0.7 s |
| a picture of 400 megapixels | 0.87 s | 23 MB | 0.14 s | **37 MB** | 0.13 s |

Bold marks where MuCraft is behind. Optimizing and merging make the whole new file in memory before it is written, and optimizing holds all objects and all compressed streams of the file until then. Before 25 December a file of 100 000 pages took 295 MB to draw a page from, 325 MB for its text and 448 MB to optimize, and the picture 50 MB.

`tools/stress.py files` draws the first three pages of each of the 10 319 PDF files of the corpus at 72 dpi, four files at a time, each with one thread (25 December):

| | MuPDF | MuCraft |
|---|---|---|
| processor time for all files | 377 s, with two that were stopped after 60 s | 124 s |
| middle file | 15 ms | 8 ms |
| 99 of 100 files are done within | 170 ms | 85 ms |
| slowest file | stopped after 60 s | 1.2 s |
| crashes | 0 | 0 |
| most memory | 6.8 GB | 0.62 GB |

A fuzzer, `examples/fuzz.rs`, mutates PDFs and renders them; it has run tens of thousands of iterations over PDF and all other formats with no panics left.
