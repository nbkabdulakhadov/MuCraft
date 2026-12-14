# Third-party material

MuCraft's code is original and MIT-licensed. It embeds two data files:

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
