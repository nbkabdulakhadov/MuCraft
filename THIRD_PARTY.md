# Third-party material

MuCraft's code is original and MIT-licensed, except for the JPEG XR
decoder (below). It embeds these data files:

| File | Source | License |
|---|---|---|
| `crates/mucraft/data/glyphlist.txt` | Adobe Glyph List (agl-aglfn) | BSD-3-Clause, Copyright 2002-2019 Adobe — header preserved in the file |
| `crates/mucraft/data/zapfdingbats.txt` | ITC Zapf Dingbats Glyph List (agl-aglfn) | BSD-3-Clause, Copyright 2002-2019 Adobe — header preserved in the file |
| `crates/mucraft/src/filter/brotli.dict` | The dictionary of the Brotli format (RFC 7932, Appendix A), packed | MIT, Copyright (c) 2009, 2010, 2013-2016 by the Brotli Authors |
| `crates/mucraft/src/formats/web/breaks.bin` | Classes of characters from the Unicode Character Database 15.0, packed | Unicode License v3, Copyright 1991-2022 Unicode, Inc. |
| `crates/mucraft/src/render/cmyk.bin` | A table of what CMYK colours look like, made by `tools/mkcmyk.py` | The measurements of ANSI/CGATS TR 001-1995, "Color Characterization Data for Type 1 Printing" (SWOP), published by [CGATS/APTech](https://printtechnologies.org/standards/characterization-data-sets) |
| `crates/mucraft/src/formats/office/widths.bin` | Advance widths (numbers only, no outlines) of Carlito and Caladea, which have those of Calibri and Cambria | SIL OFL 1.1, Copyright 2013 The Carlito Project Authors; Apache-2.0, Copyright 2012 The Caladea Project Authors |

No fonts or ICC profiles are bundled. Substitute fonts for non-embedded PDF
fonts (e.g. URW base35, Liberation, DejaVu) are loaded at runtime from the
system's font directories when present. The predefined CJK CMaps are part of
the program (see "Adobe CMap resources").

MuPDF (AGPL-3.0) is **not** part of MuCraft. MuCraft is a clean-room
implementation written from the public specifications; the `mutool` binary
was only run as a black-box reference for output comparison and benchmarks.

## JPEG XR decoder

`crates/mucraft/src/codec/jxr/` is a Rust port of the decoder in Microsoft's
jxrlib (https://github.com/4creators/jxrlib), which is under the BSD 2-Clause
license below. The port keeps its algorithms and tables; the code is new.

```
BSD 2-Clause License

Copyright © Microsoft Corp.
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Documents of Apple iWork

`crates/mucraft/src/formats/office/iwork/` is original code. What the numbered
fields of the messages in documents since 2013 mean was learnt from the
descriptions in [iWorkFileFormat](https://github.com/obriensp/iWorkFileFormat)
(Sean Patrick O'Brien), [keynote-parser](https://github.com/psobot/keynote-parser)
(Peter Sobot) and [numbers-parser](https://github.com/masaccio/numbers-parser)
(Jon Connell), all under the MIT licence.

## Microsoft Publisher

`crates/mucraft/src/formats/office/publisher.rs` is original code. How the
blocks of text in these files are found was learnt from the documentation of
[Apache POI](https://poi.apache.org/components/hpbf/) (Apache-2.0).

## Pocket Excel

The records of Pocket Excel workbooks
(`crates/mucraft/src/formats/office/pocketexcel.rs`) follow the xmerge
converter of [Apache OpenOffice](https://github.com/apache/openoffice/tree/trunk/main/xmerge)
(Apache-2.0).

## StarMath

What the records of StarMath documents are, and the words of its language
(`crates/mucraft/src/formats/office/star/math.rs`), was learnt from
[Apache OpenOffice](https://github.com/apache/openoffice/tree/AOO340/main)
3.4 (`starmath` and `binfilter`, Apache-2.0).

## Office preset shapes, PowerPoint 95

`crates/mucraft/src/formats/office/ppt95.rs` follows the notes on the records
of PowerPoint 95 in `craft-ppt-binary`, and
`crates/mucraft/src/formats/office/preset/` (all but `geo.rs` and `mod.rs`)
is adapted from `craft-drawingml` of
[craft-libs](https://github.com/storytold/craft-libs), which is licensed under
MIT or Apache-2.0; it is used here under the MIT licence:

```
MIT License

Copyright (c) 2026 ArtCraft Team and the craft-libs contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

The rules for the scripts of India and South East Asia in
`crates/mucraft/src/font/indic.rs`, and parts of `shape.rs` and `otl.rs`
beside it, follow the algorithms of
[HarfBuzz](https://github.com/harfbuzz/harfbuzz), which is licensed under the
"Old MIT" licence:

```
Copyright © 2010-2022  Google, Inc.
Copyright © 2015-2020  Ebrahim Byagowi
Copyright © 2019,2020  Facebook, Inc.
Copyright © 2012,2015  Mozilla Foundation
Copyright © 2011  Codethink Limited
Copyright © 2008,2010  Nokia Corporation and/or its subsidiary(-ies)
Copyright © 2009  Keith Stribley
Copyright © 2011  Martin Hosken and SIL International
Copyright © 2007  Chris Wilson
Copyright © 2005,2006,2020,2021,2022,2023  Behdad Esfahbod
Copyright © 2004,2007,2008,2009,2010,2013,2021,2022,2023  Red Hat, Inc.
Copyright © 1998-2005  David Turner and Werner Lemberg
Copyright © 2016  Igalia S.L.
Copyright © 2022  Matthias Clasen
Copyright © 2018,2021  Khaled Hosny
Copyright © 2018,2019,2020  Adobe, Inc
Copyright © 2013-2015  Alexei Podtelezhnikov

Permission is hereby granted, without written agreement and without
license or royalty fees, to use, copy, modify, and distribute this
software and its documentation for any purpose, provided that the
above copyright notice and the following two paragraphs appear in
all copies of this software.

IN NO EVENT SHALL THE COPYRIGHT HOLDER BE LIABLE TO ANY PARTY FOR
DIRECT, INDIRECT, SPECIAL, INCIDENTAL, OR CONSEQUENTIAL DAMAGES
ARISING OUT OF THE USE OF THIS SOFTWARE AND ITS DOCUMENTATION, EVEN
IF THE COPYRIGHT HOLDER HAS BEEN ADVISED OF THE POSSIBILITY OF SUCH
DAMAGE.

THE COPYRIGHT HOLDER SPECIFICALLY DISCLAIMS ANY WARRANTIES, INCLUDING,
BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND
FITNESS FOR A PARTICULAR PURPOSE.  THE SOFTWARE PROVIDED HEREUNDER IS
ON AN "AS IS" BASIS, AND THE COPYRIGHT HOLDER HAS NO OBLIGATION TO
PROVIDE MAINTENANCE, SUPPORT, UPDATES, ENHANCEMENTS, OR MODIFICATIONS.
```

## pdf.js (glyph numbers of well-known fonts)

`crates/mucraft/src/font/glyph_order.rs` holds the tables of `src/core/standard_fonts.js` that say which characters the glyphs of Arial, Times New Roman, Trebuchet MS, Arial Black and Calibri are, rewritten as runs. Copyright Mozilla Foundation, Apache License 2.0 (https://www.apache.org/licenses/LICENSE-2.0). Source: https://github.com/mozilla/pdf.js

## Adobe CMap resources

`crates/mucraft/src/font/cmaps.bin` is made by `tools/mkcmaps.py` from the character maps of https://github.com/adobe-type-tools/cmap-resources (BSD-3-Clause):

```
Copyright 1990-2023 Adobe. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

Redistributions of source code must retain the above copyright notice,
this list of conditions and the following disclaimer.

Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

Neither the name of Adobe nor the names of its contributors may be
used to endorse or promote products derived from this software without
specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```
