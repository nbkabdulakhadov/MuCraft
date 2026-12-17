#!/usr/bin/env python3
"""Packs Adobe's character maps for Chinese, Japanese and Korean fonts into
crates/mucraft/src/font/cmaps.bin.

usage: tools/mkcmaps.py cmap-resources.tar.gz
(https://github.com/adobe-type-tools/cmap-resources, BSD-3-Clause)

The file is a list of entries: the length of the name, the name, the length of the data (4 bytes,
low first) and the data, deflated. Numbers in the data are in groups of 7 bits, the lowest first,
with the top bit set on all but the last; those with a sign are doubled, plus one when negative.

A map is: the length and the name of the map that it goes on from (0: none), the writing mode, the
count of the code spaces and for each its length in bytes, its first and its last code; then for
each length from 1 to 4 the CID ranges and after them the same of the ranges for undefined codes:
their count and for each the distance from the last range, its length less one, and the difference
(signed) of its CID from the one that would go on from the last range.

An entry "Adobe-Japan1" and so on, without more, says which character each CID is: for each the
difference (signed) from the character before it plus one.
"""
import re, sys, tarfile, unicodedata, zlib

# Not for PDF, and the same as those for UTF-16 in what they say.
SKIP = re.compile(r'UTF8|UTF32|Manga')
# Where a CID has no Unicode of its own, the characters of older encodings tell.
LEGACY = {
    'Adobe-Japan1': [('90ms-RKSJ-H', 'cp932'), ('RKSJ-H', 'cp932'), ('90pv-RKSJ-H', 'cp932'), ('Add-RKSJ-H', 'cp932'), ('Ext-RKSJ-H', 'cp932'), ('78ms-RKSJ-H', 'cp932'), ('78-RKSJ-H', 'cp932')],
    'Adobe-Korea1': [('KSCms-UHC-HW-H', 'cp949'), ('KSCms-UHC-H', 'cp949')],
    'Adobe-GB1': [('GBK-EUC-H', 'gbk'), ('GBKp-EUC-H', 'gbk'), ('GB-EUC-H', 'gbk')],
    'Adobe-CNS1': [('ETen-B5-H', 'cp950'), ('ETenms-B5-H', 'cp950'), ('B5-H', 'cp950')],
}


def uint(n):
    out = bytearray()
    while n > 127:
        out.append(n & 127 | 128)
        n >>= 7
    out.append(n)
    return bytes(out)


def sint(n):
    return uint(n * 2 if n >= 0 else -n * 2 - 1)


def parse(text):
    """(base, writing mode, spaces, {length: [(lo, hi, cid)]}, the same of undefined codes)"""
    base = re.search(r'/(\S+)\s+usecmap', text)
    mode = re.search(r'/WMode\s+(\d)', text)
    spaces, cid, undefined = [], {}, {}
    for kind, body in re.findall(r'begin(codespacerange|cidrange|cidchar|notdefrange|notdefchar)(.*?)end\1', text, re.S):
        f = body.split()
        step = 3 if kind in ('cidrange', 'notdefrange') else 2
        for i in range(0, len(f), step):
            lo = f[i].strip('<>')
            n = len(lo) // 2
            hi = f[i + 1].strip('<>') if step == 3 or kind == 'codespacerange' else lo
            if kind == 'codespacerange':
                spaces.append((n, int(lo, 16), int(hi, 16)))
            else:
                (cid if kind.startswith('cid') else undefined).setdefault(n, []).append((int(lo, 16), int(hi, 16), int(f[i + step - 1])))
    return base and base[1], int(mode[1]) if mode else 0, spaces, cid, undefined


def ranges(of):
    out = b''
    for n in range(1, 5):
        rs = []
        for lo, hi, c in sorted(of.get(n, [])):
            if rs and rs[-1][1] + 1 == lo and rs[-1][2] + lo - rs[-1][0] == c:
                rs[-1][1] = hi
            else:
                rs.append([lo, hi, c])
        out += uint(len(rs))
        code = cid = 0
        for lo, hi, c in rs:
            out += uint(lo - code) + uint(hi - lo) + sint(c - cid)
            code, cid = hi + 1, c + hi - lo + 1
    return out


def lookup(maps, name):
    """{(length, code): cid}"""
    base, _, _, cid, _ = maps[name]
    out = lookup(maps, base) if base else {}
    for n, rs in cid.items():
        for lo, hi, c in rs:
            for k in range(lo, hi + 1):
                out[n, k] = c + k - lo
    return out


def main():
    maps = {}
    with tarfile.open(sys.argv[1]) as t:
        for m in t:
            if '/CMap/' in m.name and m.isfile():
                maps[m.name.rsplit('/', 1)[1]] = parse(t.extractfile(m).read().decode('latin-1'))
    entries = {}
    for name, (base, mode, spaces, cid, undefined) in maps.items():
        if SKIP.search(name) or name.startswith('Identity'):
            continue
        d = uint(len(base or '')) + (base or '').encode() + uint(mode) + uint(len(spaces))
        for n, lo, hi in spaces:
            d += uint(n) + uint(lo) + uint(hi)
        entries[name] = d + ranges(cid) + ranges(undefined)
    unicode = {'Adobe-Japan1': 'UniJIS-UTF32-H', 'Adobe-GB1': 'UniGB-UTF32-H', 'Adobe-CNS1': 'UniCNS-UTF32-H', 'Adobe-Korea1': 'UniKS-UTF32-H', 'Adobe-KR': 'UniAKR-UTF32-H', 'Adobe-Japan2': 'UniHojo-UTF32-H'}
    for collection, name in unicode.items():
        chars = {}
        # Of several characters an ordinary one, not one for compatibility.
        odd = lambda u: 0xF900 <= u < 0xFB00 or 0x2E80 <= u < 0x2FE0 or 0x2329 <= u < 0x232B or 0x2F800 <= u < 0x2FA20 or 0xE000 <= u < 0xF900 or u == 0xA0 or u == 0xAD
        for (_, u), c in sorted(lookup(maps, name).items(), key=lambda x: (odd(x[0][1]), x[0][1])):
            # Compatible ideographs are the ones that they are compatible to.
            chars.setdefault(c, ord(unicodedata.normalize('NFC', chr(u))) if odd(u) and len(unicodedata.normalize('NFC', chr(u))) == 1 else u)
        for also in [name[:-1] + 'V'] + (['UniJIS2004-UTF32-H', 'UniJIS2004-UTF32-V', 'UniJISX0213-UTF32-H', 'UniJISX02132004-UTF32-H'] if 'Japan1' in collection else []):
            for (_, u), c in sorted(lookup(maps, also).items()) if also in maps else []:
                chars.setdefault(c, u)
        for old, codec in LEGACY.get(collection, []):
            for (n, code), c in sorted(lookup(maps, old).items()):
                try:
                    s = code.to_bytes(n, 'big').decode(codec)
                except UnicodeDecodeError:
                    continue
                if len(s) == 1 and ord(s) >= 32:
                    chars.setdefault(c, ord(s))
        d, last = b'', 0
        for c in range(max(chars) + 1):
            u = chars.get(c, 0)
            d += sint(u - last)
            last = u + 1
        entries[collection] = d
        print(collection, max(chars) + 1, 'CIDs,', len(chars), 'known')
    out = b''
    for name, d in sorted(entries.items()):
        z = zlib.compressobj(9, zlib.DEFLATED, -15, 9)
        z = z.compress(d) + z.flush()
        out += bytes([len(name)]) + name.encode() + len(z).to_bytes(4, 'little') + z
    open('crates/mucraft/src/font/cmaps.bin', 'wb').write(out)
    print(len(entries), 'entries,', len(out), 'bytes')


main()
