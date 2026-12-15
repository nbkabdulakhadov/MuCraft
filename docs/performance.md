# Quality and speed

These numbers come from `tools/compare.py`, which compares MuCraft against `mutool draw` on the test corpus at 72–100 dpi:
- The mean absolute pixel difference is between 0.01 and 3.2 out of 255.
- Most of the remaining difference comes from anti-aliasing and from fonts that were substituted.
- Lossless JPEG 2000 decodes bit-exactly against OpenJPEG.
- JPEG output is within ±3 of libjpeg.

## Speed against MuPDF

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
