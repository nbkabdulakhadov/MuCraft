# Third-party material

MuCraft's code is original and MIT-licensed, except for the JPEG XR
decoder (below). It embeds two data files:

| File | Source | License |
|---|---|---|
| `crates/mucraft/data/glyphlist.txt` | Adobe Glyph List (agl-aglfn) | BSD-3-Clause, Copyright 2002-2019 Adobe — header preserved in the file |
| `crates/mucraft/data/zapfdingbats.txt` | ITC Zapf Dingbats Glyph List (agl-aglfn) | BSD-3-Clause, Copyright 2002-2019 Adobe — header preserved in the file |

No fonts, ICC profiles or CMap resources are bundled. Substitute fonts for
non-embedded PDF fonts (e.g. URW base35, Liberation, DejaVu) and predefined
CJK CMaps are loaded at runtime from the system's font directories when present.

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
