"""Generates feature-test PDFs into tests/gen/ (run: python3 -I tools/mkpdf.py)."""
import os, zlib, io, struct

OUT = os.path.join(os.path.dirname(__file__), '..', 'tests', 'gen')
os.makedirs(OUT, exist_ok=True)


class PDF:
    def __init__(self):
        self.objs = []

    def add(self, body):
        self.objs.append(body)
        return len(self.objs)

    def reserve(self):
        self.objs.append(None)
        return len(self.objs)

    def set(self, num, body):
        self.objs[num - 1] = body

    @staticmethod
    def stream(dict_body, data, compress=True):
        if isinstance(data, str):
            data = data.encode('latin-1')
        if compress:
            data = zlib.compress(data)
            dict_body = dict_body + ' /Filter /FlateDecode'
        return ('<< %s /Length %d >>\nstream\n' % (dict_body, len(data))).encode('latin-1') + data + b'\nendstream'

    def save(self, name, root):
        out = io.BytesIO()
        out.write(b'%PDF-1.7\n%\xe2\xe3\xcf\xd3\n')
        offs = []
        for i, o in enumerate(self.objs):
            offs.append(out.tell())
            if isinstance(o, str):
                o = o.encode('latin-1')
            out.write(b'%d 0 obj\n' % (i + 1) + o + b'\nendobj\n')
        x = out.tell()
        out.write(b'xref\n0 %d\n0000000000 65535 f \n' % (len(self.objs) + 1))
        for o in offs:
            out.write(b'%010d 00000 n \n' % o)
        out.write(b'trailer\n<< /Size %d /Root %d 0 R >>\nstartxref\n%d\n%%%%EOF\n' % (len(self.objs) + 1, root, x))
        with open(os.path.join(OUT, name), 'wb') as f:
            f.write(out.getvalue())


def simple(name, content, resources='<< >>', extra=None, size=(300, 300), annots=None):
    p = PDF()
    cat = p.reserve()
    pages = p.reserve()
    if extra:
        resources = extra(p, resources)
    c = p.add(PDF.stream('', content))
    ann = ''
    if annots:
        ann = ' /Annots [%s]' % ' '.join('%d 0 R' % p.add(a(p)) for a in annots)
    page = p.add('<< /Type /Page /Parent %d 0 R /MediaBox [0 0 %d %d] /Contents %d 0 R /Resources %s%s >>' % (pages, size[0], size[1], c, resources, ann))
    p.set(pages, '<< /Type /Pages /Kids [%d 0 R] /Count 1 >>' % page)
    p.set(cat, '<< /Type /Catalog /Pages %d 0 R >>' % pages)
    p.save(name, cat)


# 1. Paths: fills, strokes, joins, caps, dashes, even-odd, curves
simple('paths.pdf', '''
1 0 0 RG 0 0 1 rg 10 w
20 20 m 120 60 l 40 120 l h B
0 j 0 J 150 20 m 200 80 l 250 20 l S
1 j 1 J 150 100 m 200 160 l 250 100 l S
2 j 2 J 150 180 m 200 240 l 250 180 l S
0.2 0.6 0.2 rg 30 180 m 60 290 l 90 180 l 0 220 l 120 220 l h f*
0 0 0 RG 2 w [6 3] 0 d 20 160 m 280 160 l S [] 0 d
0.5 w 0 0 0 RG 160 260 m 160 300 220 300 220 260 c 220 220 160 220 160 260 c S
0.8 0.2 0.8 rg 230 230 m 230 290 290 290 290 230 c f
''')

# 2. Axial and radial shadings via sh and shading patterns
def shading_res(p, r):
    f = p.add('<< /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >>')
    f2 = p.add('<< /FunctionType 2 /Domain [0 1] /C0 [1 1 0] /C1 [0 0.5 0] /N 1 >>')
    stitch = p.add('<< /FunctionType 3 /Domain [0 1] /Functions [%d 0 R %d 0 R] /Bounds [0.5] /Encode [0 1 0 1] >>' % (f, f2))
    ax = p.add('<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 300 0] /Function %d 0 R /Extend [true true] >>' % stitch)
    rad = p.add('<< /ShadingType 3 /ColorSpace /DeviceRGB /Coords [220 220 0 220 220 60] /Function %d 0 R /Extend [false true] >>' % f)
    pat = p.add('<< /Type /Pattern /PatternType 2 /Shading %d 0 R /Matrix [1 0 0 1 0 0] >>' % ax)
    return '<< /Shading << /Sh1 %d 0 R /Sh2 %d 0 R >> /Pattern << /P1 %d 0 R >> >>' % (ax, rad, pat)

simple('shading.pdf', '''
q 0 0 300 100 re W n /Sh1 sh Q
q 0 200 m 300 200 l 300 300 l 0 300 l h W n /Sh2 sh Q
/Pattern cs /P1 scn 20 120 m 150 180 l 280 120 l f
''', extra=shading_res)

# 3. Transparency: constant alpha, blend modes, groups, soft mask (luminosity)
def transp_res(p, r):
    gs1 = p.add('<< /Type /ExtGState /ca 0.5 /CA 0.5 >>')
    gs2 = p.add('<< /Type /ExtGState /BM /Multiply >>')
    grad_f = p.add('<< /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>')
    grad = p.add('<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 300 0] /Function %d 0 R /Extend [true true] >>' % grad_f)
    mask_form = p.add(PDF.stream('/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /CS /DeviceGray >> /Resources << /Shading << /G %d 0 R >> >>' % grad, '/G sh'))
    gs3 = p.add('<< /Type /ExtGState /SMask << /Type /Mask /S /Luminosity /G %d 0 R >> >>' % mask_form)
    grp = p.add(PDF.stream('/Type /XObject /Subtype /Form /BBox [0 0 300 300] /Group << /S /Transparency /I true >>', '1 0 0 rg 150 20 100 100 re f 0 0 1 rg 190 60 100 100 re f'))
    gs4 = p.add('<< /Type /ExtGState /ca 0.4 >>')
    return '<< /ExtGState << /A %d 0 R /M %d 0 R /S %d 0 R /H %d 0 R >> /XObject << /Grp %d 0 R >> >>' % (gs1, gs2, gs3, gs4, grp)

simple('transparency.pdf', '''
1 0 0 rg 20 20 100 100 re f
q /A gs 0 0 1 rg 60 60 100 100 re f Q
q /M gs 0 1 0 rg 20 170 100 100 re f 1 1 0 rg 70 200 100 80 re f Q
q /S gs 0 0 0 rg 150 170 140 120 re f Q
q /H gs /Grp Do Q
''', extra=transp_res)

# 4. Images: RGB flate with smask, gray, 1-bit stencil, indexed, JPEG
def images_res(p, r):
    w = h = 16
    rgb = bytes(v for y in range(h) for x in range(w) for v in (x * 16, y * 16, 128))
    alpha = bytes(min(255, (x + y) * 8) for y in range(h) for x in range(w))
    sm = p.add(PDF.stream('/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceGray /BitsPerComponent 8', alpha))
    im1 = p.add(PDF.stream('/Type /XObject /Subtype /Image /Width 16 /Height 16 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask %d 0 R' % sm, rgb))
    mask = bytes([0b10101010, 0b01010101] * 8)
    im2 = p.add(PDF.stream('/Type /XObject /Subtype /Image /Width 16 /Height 8 /ImageMask true /BitsPerComponent 1', mask[:16]))
    pal = b''.join(bytes(c) for c in [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0)])
    idx = bytes([0x1B, 0xE4] * 8)  # 2-bit indices
    im3 = p.add(PDF.stream('/Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace [/Indexed /DeviceRGB 3 <%s>] /BitsPerComponent 2' % pal.hex(), idx))
    try:
        from PIL import Image
        img = Image.new('RGB', (64, 48))
        px = img.load()
        for y in range(48):
            for x in range(64):
                px[x, y] = (x * 4, 255 - y * 5, (x * y) % 256)
        b = io.BytesIO(); img.save(b, 'JPEG', quality=90)
        jp = b.getvalue()
        im4 = p.add(('<< /Type /XObject /Subtype /Image /Width 64 /Height 48 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length %d >>\nstream\n' % len(jp)).encode() + jp + b'\nendstream')
        img2 = img.convert('CMYK'); b = io.BytesIO(); img2.save(b, 'JPEG', quality=90); jc = b.getvalue()
        im5 = p.add(('<< /Type /XObject /Subtype /Image /Width 64 /Height 48 /ColorSpace /DeviceCMYK /BitsPerComponent 8 /Decode [1 0 1 0 1 0 1 0] /Filter /DCTDecode /Length %d >>\nstream\n' % len(jc)).encode() + jc + b'\nendstream')
    except ImportError:
        im4 = im5 = im1
    return '<< /XObject << /I1 %d 0 R /I2 %d 0 R /I3 %d 0 R /I4 %d 0 R /I5 %d 0 R >> >>' % (im1, im2, im3, im4, im5)

simple('images.pdf', '''
0.9 0.9 0.9 rg 0 0 300 300 re f
q 120 0 0 120 10 170 cm /I1 Do Q
q 0 0.6 0 rg 120 0 0 60 160 210 cm /I2 Do Q
q 80 0 0 80 10 70 cm /I3 Do Q
q 128 0 0 96 100 60 cm /I4 Do Q
q 0.866 0.5 -0.5 0.866 0 0 cm 64 0 0 48 200 -60 cm /I5 Do Q
BI /W 4 /H 4 /CS /G /BPC 8 ID
\x00\x55\xaa\xff\x55\xaa\xff\x00\xaa\xff\x00\x55\xff\x00\x55\xaa
EI
''', extra=images_res)

# 5. Text: base14 (substituted), embedded TrueType (Identity-H), Type3, render modes, CID
def text_res(p, r):
    f1 = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>')
    f2 = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Times-BoldItalic >>')
    f3 = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>')
    # Type3 font with two glyphs: a square and a triangle
    sq = p.add(PDF.stream('', '1000 0 0 0 750 750 d1 0 0 750 750 re f'))
    tri = p.add(PDF.stream('', '1000 0 d0 1 0 0 rg 0 0 m 375 750 l 750 0 l f'))
    f4 = p.add('<< /Type /Font /Subtype /Type3 /FontBBox [0 0 750 750] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /sq %d 0 R /tri %d 0 R >> /Encoding << /Differences [65 /sq /tri] >> /FirstChar 65 /LastChar 66 /Widths [1000 1000] /Resources << >> >>' % (sq, tri))
    fonts = '/F1 %d 0 R /F2 %d 0 R /F3 %d 0 R /F4 %d 0 R' % (f1, f2, f3, f4)
    ttf = '/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf'
    if os.path.exists(ttf):
        data = open(ttf, 'rb').read()
        ff = p.add(PDF.stream('/Length1 %d' % len(data), data))
        fd = p.add('<< /Type /FontDescriptor /FontName /DejaVuSans /Flags 32 /FontBBox [-1021 -463 1793 1232] /ItalicAngle 0 /Ascent 928 /Descent -236 /CapHeight 700 /StemV 80 /FontFile2 %d 0 R >>' % ff)
        cid = p.add('<< /Type /Font /Subtype /CIDFontType2 /BaseFont /DejaVuSans /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor %d 0 R /DW 600 /CIDToGIDMap /Identity >>' % fd)
        # ToUnicode for the gids we use is built by the generator below
        f5 = p.add('<< /Type /Font /Subtype /Type0 /BaseFont /DejaVuSans /Encoding /Identity-H /DescendantFonts [%d 0 R] >>' % cid)
        fonts += ' /F5 %d 0 R' % f5
        t1 = '/usr/share/fonts/type1/urw-base35/NimbusRoman-Regular.t1'
        if os.path.exists(t1):
            d1 = open(t1, 'rb').read()
            ff1 = p.add(PDF.stream('/Length1 %d /Length2 0 /Length3 0' % len(d1), d1))
            fd1 = p.add('<< /Type /FontDescriptor /FontName /NimbusRoman-Regular /Flags 34 /FontBBox [-168 -281 1000 924] /ItalicAngle 0 /Ascent 683 /Descent -217 /CapHeight 662 /StemV 84 /FontFile %d 0 R >>' % ff1)
            f6 = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /NimbusRoman-Regular /FontDescriptor %d 0 R /Encoding /WinAnsiEncoding >>' % fd1)
            fonts += ' /F6 %d 0 R' % f6
    return '<< /Font << %s >> >>' % fonts

def gids_for(text):
    try:
        import importlib
    except Exception:
        pass
    return None

simple('text.pdf', '''
BT /F1 18 Tf 10 270 Td (Helvetica WinAnsi: \\(caf\\351\\)) Tj ET
BT /F2 16 Tf 10 245 Td (Times Bold Italic) Tj ET
BT /F3 12 Tf 10 225 Td 2 Tc (Courier spaced) Tj ET
BT /F1 14 Tf 10 200 Td [(Kern)-500(ed)1000(TJ)] TJ ET
BT /F4 24 Tf 10 160 Td (ABAB) Tj ET
BT 1 Tr 0 0 1 RG 0.5 w /F1 28 Tf 150 160 Td (Stroke) Tj ET
q BT 7 Tr /F1 40 Tf 10 100 Td (CLIP) Tj ET 0 0 1 rg 0 0 300 300 re f Q
BT /F6 16 Tf 150 120 Td (Embedded Type1) Tj ET
BT /F1 12 Tf 200 40 Td 90 Tz (Scaled) Tj ET
BT /F5 16 Tf 10 20 Td <0024004500260027> Tj ET
''', extra=text_res)

# 6. Tiling patterns (colored + uncolored) and dashed rect clip
def pat_res(p, r):
    cell = PDF.stream('/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20 /Resources << >>', '1 0 0 rg 0 0 10 10 re f 0 0 1 rg 10 10 10 10 re f')
    p1 = p.add(cell)
    cell2 = PDF.stream('/Type /Pattern /PatternType 1 /PaintType 2 /TilingType 1 /BBox [0 0 12 12] /XStep 12 /YStep 12 /Resources << >>', '6 6 m 12 6 l 6 12 l h f')
    p2 = p.add(cell2)
    return '<< /Pattern << /P1 %d 0 R /P2 %d 0 R >> /ColorSpace << /CSP [/Pattern /DeviceRGB] >> >>' % (p1, p2)

simple('patterns.pdf', '''
/Pattern cs /P1 scn 20 20 260 120 re f
/CSP cs 0 0.6 0 /P2 scn 20 160 m 150 290 l 280 160 l f
''', extra=pat_res)

# 7. Annotations + optional content
def oc_extra(p, r):
    return r

def ann_square(p):
    ap = p.add(PDF.stream('/Type /XObject /Subtype /Form /BBox [0 0 100 50]', '1 0.5 0 rg 0 0 100 50 re f 0 g BT /Helvetica 12 Tf 5 20 Td (Annot) Tj ET'))
    return '<< /Type /Annot /Subtype /Square /Rect [50 200 250 250] /AP << /N %d 0 R >> >>' % ap

simple('annots.pdf', '0 0 1 rg 20 20 260 100 re f', annots=[ann_square])

# 8. Broken xref (offsets wrong) to test repair
simple('repair_src.pdf', '0 0.5 0 rg 50 50 200 200 re f')
data = open(os.path.join(OUT, 'repair_src.pdf'), 'rb').read()
data = data.replace(b'xref\n0', b'xref\n0').replace(b'startxref\n', b'startxref\n9')  # bogus startxref
open(os.path.join(OUT, 'repaired.pdf'), 'wb').write(data)

# 9. Mesh shadings (type 4 free-form triangles, type 6 coons patch)
def mesh_res(p, r):
    def coord(v):
        return struct.pack('>H', int(v / 300 * 65535))
    tri = b''
    for flag, x, y, c in [(0, 20, 20, (255, 0, 0)), (0, 150, 280, (0, 255, 0)), (0, 280, 20, (0, 0, 255))]:
        tri += bytes([flag]) + coord(x) + coord(y) + bytes(c)
    s4 = p.add(PDF.stream('/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 16 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 300 0 300 0 1 0 1 0 1]', tri))
    return '<< /Shading << /M4 %d 0 R >> >>' % s4

simple('mesh.pdf', '/M4 sh', extra=mesh_res)

print('generated into', os.path.abspath(OUT))

# 10. JPEG 2000 image (JPXDecode), lossless RGB and lossy with alpha (SMaskInData)
def jpx_res(p, r):
    try:
        from PIL import Image
    except ImportError:
        return '<< >>'
    import math
    im = Image.new('RGB', (96, 64)); px = im.load()
    for y in range(64):
        for x in range(96):
            px[x, y] = (int(127 + 127 * math.sin(x / 6.0)), (y * 4) % 256, (x * y) % 256)
    b = io.BytesIO(); im.save(b, 'JPEG2000', irreversible=False); j1 = b.getvalue()
    i1 = p.add(('<< /Type /XObject /Subtype /Image /Width 96 /Height 64 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /JPXDecode /Length %d >>\nstream\n' % len(j1)).encode() + j1 + b'\nendstream')
    b = io.BytesIO(); im.convert('L').save(b, 'JPEG2000', irreversible=True, quality_mode='rates', quality_layers=[8]); j2 = b.getvalue()
    i2 = p.add(('<< /Type /XObject /Subtype /Image /Width 96 /Height 64 /Filter /JPXDecode /Length %d >>\nstream\n' % len(j2)).encode() + j2 + b'\nendstream')
    return '<< /XObject << /J1 %d 0 R /J2 %d 0 R >> >>' % (i1, i2)

simple('jpx.pdf', 'q 192 0 0 128 20 160 cm /J1 Do Q q 192 0 0 128 20 20 cm /J2 Do Q', extra=jpx_res)

# 11. AcroForm: text field, check box with on/off appearances, combo box
def form_pdf():
    p = PDF()
    cat = p.reserve(); pages = p.reserve(); page = p.reserve()
    helv = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>')
    on = p.add(PDF.stream('/Type /XObject /Subtype /Form /BBox [0 0 20 20]', '0 g 4 4 12 12 re f'))
    off = p.add(PDF.stream('/Type /XObject /Subtype /Form /BBox [0 0 20 20]', '0 G 1 w 0.5 0.5 19 19 re S'))
    tx = p.add('<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [50 200 250 225] /DA (/Helv 12 Tf 0 0 1 rg) /F 4 /P %d 0 R /MK << /BG [0.9 0.9 0.9] >> >>' % page)
    cb = p.add('<< /Type /Annot /Subtype /Widget /FT /Btn /T (agree) /Rect [50 150 70 170] /V /Off /AS /Off /F 4 /P %d 0 R /AP << /N << /Yes %d 0 R /Off %d 0 R >> >> >>' % (page, on, off))
    ch = p.add('<< /Type /Annot /Subtype /Widget /FT /Ch /Ff 131072 /T (city) /Opt [(Tashkent) (Samarkand) (Bukhara)] /Rect [50 100 250 125] /DA (/Helv 0 Tf 0 g) /F 4 /P %d 0 R >>' % page)
    c = p.add(PDF.stream('', 'BT /F1 14 Tf 50 250 Td (Form test) Tj ET'))
    p.set(page, '<< /Type /Page /Parent %d 0 R /MediaBox [0 0 300 300] /Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> /Annots [%d 0 R %d 0 R %d 0 R] >>' % (pages, c, helv, tx, cb, ch))
    p.set(pages, '<< /Type /Pages /Kids [%d 0 R] /Count 1 >>' % page)
    p.set(cat, '<< /Type /Catalog /Pages %d 0 R /AcroForm << /Fields [%d 0 R %d 0 R %d 0 R] /DR << /Font << /Helv %d 0 R >> >> /DA (/Helv 0 Tf 0 g) >> >>' % (pages, tx, cb, ch, helv))
    p.save('form.pdf', cat)

form_pdf()

# 12. Unsigned signature field (sign it with tools/mksigned.sh)
def sig_pdf():
    p = PDF()
    cat = p.reserve(); pages = p.reserve(); page = p.reserve()
    f = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>')
    sig = p.add('<< /Type /Annot /Subtype /Widget /FT /Sig /T (Signature1) /Rect [50 50 250 100] /F 4 /P %d 0 R >>' % page)
    # A text field that can be filled after signing (incremental update).
    tx = p.add('<< /Type /Annot /Subtype /Widget /FT /Tx /T (note) /Rect [50 150 250 175] /DA (/Helv 12 Tf 0 g) /F 4 /P %d 0 R >>' % page)
    c = p.add(PDF.stream('', 'BT /F1 14 Tf 50 250 Td (Signed document) Tj ET'))
    p.set(page, '<< /Type /Page /Parent %d 0 R /MediaBox [0 0 300 300] /Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> /Annots [%d 0 R %d 0 R] >>' % (pages, c, f, sig, tx))
    p.set(pages, '<< /Type /Pages /Kids [%d 0 R] /Count 1 >>' % page)
    p.set(cat, '<< /Type /Catalog /Pages %d 0 R /AcroForm << /Fields [%d 0 R %d 0 R] /SigFlags 3 /DR << /Font << /Helv %d 0 R >> >> >> >>' % (pages, sig, tx, f))
    p.save('unsigned.pdf', cat)

sig_pdf()

# 13. Form with calculation and format scripts plus a document-level script
def calc_pdf():
    p = PDF()
    cat = p.reserve(); pages = p.reserve(); page = p.reserve()
    helv = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>')
    def field(name, y, extra=''):
        return p.add('<< /Type /Annot /Subtype /Widget /FT /Tx /T (%s) /Rect [100 %d 250 %d] /DA (/Helv 12 Tf 0 g) /F 4 /P %d 0 R %s >>' % (name, y, y + 20, page, extra))
    qty = field('qty', 240)
    price = field('price', 200)
    total = field('total', 160, '/AA << /C << /S /JavaScript /JS (AFSimple_Calculate\\("PRD", ["qty", "price"]\\);) >> /F << /S /JavaScript /JS (AFNumber_Format\\(2, 0, 0, 0, "$", true\\);) >> >>')
    dbl = field('double', 120, '/AA << /C << /S /JavaScript /JS (event.value = this.getField\\("qty"\\).value * 2 + bonus\\(\\);) >> >>')
    docjs = p.add('<< /S /JavaScript /JS (function bonus\\(\\) { return 1; } console.println\\("doc script ran"\\);) >>')
    names = p.add('<< /Names [(init) %d 0 R] >>' % docjs)
    c = p.add(PDF.stream('', 'BT /F1 12 Tf 20 245 Td (qty) Tj 0 -40 Td (price) Tj 0 -40 Td (total) Tj 0 -40 Td (double) Tj ET'))
    p.set(page, '<< /Type /Page /Parent %d 0 R /MediaBox [0 0 300 300] /Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> /Annots [%d 0 R %d 0 R %d 0 R %d 0 R] >>' % (pages, c, helv, qty, price, total, dbl))
    p.set(pages, '<< /Type /Pages /Kids [%d 0 R] /Count 1 >>' % page)
    p.set(cat, '<< /Type /Catalog /Pages %d 0 R /Names << /JavaScript %d 0 R >> /AcroForm << /Fields [%d 0 R %d 0 R %d 0 R %d 0 R] /CO [%d 0 R %d 0 R] /DR << /Font << /Helv %d 0 R >> >> /DA (/Helv 0 Tf 0 g) >> >>' % (pages, names, qty, price, total, dbl, total, dbl, helv))
    p.save('calc.pdf', cat)

calc_pdf()

# 14. Acrobat formatting/validation functions, regular expressions and Date
def afforms_pdf():
    p = PDF()
    cat = p.reserve(); pages = p.reserve(); page = p.reserve()
    helv = p.add('<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>')
    def js(code):
        return '<< /S /JavaScript /JS (%s) >>' % code.replace('\\', '\\\\').replace('(', '\\(').replace(')', '\\)')
    def field(name, y, aa):
        acts = ' '.join('/%s %s' % (k, js(v)) for k, v in aa.items())
        return p.add('<< /Type /Annot /Subtype /Widget /FT /Tx /T (%s) /Rect [100 %d 290 %d] /DA (/Helv 11 Tf 0 g) /F 4 /P %d 0 R /AA << %s >> >>' % (name, y, y + 20, page, acts))
    name = field('name', 250, {'K': r'if (event.willCommit) event.value = String(event.value).replace(/\s+/g, " ").replace(/^\s|\s$/g, "").toUpperCase();'})
    born = field('born', 215, {'K': 'AFDate_KeystrokeEx("dd/mm/yyyy");', 'F': 'AFDate_FormatEx("dd mmm yyyy");'})
    phone = field('phone', 180, {'K': 'AFSpecial_Keystroke(2);', 'F': 'AFSpecial_Format(2);'})
    age = field('age', 145, {'V': 'AFRange_Validate(true, 0, true, 120);'})
    days = field('days', 110, {'C': 'var b = util.scand("dd/mm/yyyy", this.getField("born").value); event.value = b ? Math.round((new Date(2026, 11, 14) - b) / 864e5) : "";'})
    tag = field('tag', 75, {'C': 'event.value = initials(this.getField("name").value) + "-" + cfg.suffix;'})
    docjs = p.add(js('var cfg = JSON.parse(\'{"suffix": "UZ"}\'); function initials(s) { var m = String(s).match(/\\b\\w/g); return m ? m.join("") : ""; }'))
    names = p.add('<< /Names [(helpers) %d 0 R] >>' % docjs)
    labels = ''.join('BT /F1 10 Tf 20 %d Td (%s) Tj ET ' % (y + 6, t) for t, y in [('name', 250), ('born', 215), ('phone', 180), ('age', 145), ('days', 110), ('tag', 75)])
    c = p.add(PDF.stream('', labels))
    flds = [name, born, phone, age, days, tag]
    p.set(page, '<< /Type /Page /Parent %d 0 R /MediaBox [0 0 300 300] /Contents %d 0 R /Resources << /Font << /F1 %d 0 R >> >> /Annots [%s] >>' % (pages, c, helv, ' '.join('%d 0 R' % f for f in flds)))
    p.set(pages, '<< /Type /Pages /Kids [%d 0 R] /Count 1 >>' % page)
    p.set(cat, '<< /Type /Catalog /Pages %d 0 R /Names << /JavaScript %d 0 R >> /AcroForm << /Fields [%s] /CO [%d 0 R %d 0 R] /DR << /Font << /Helv %d 0 R >> >> /DA (/Helv 0 Tf 0 g) >> >>' % (pages, names, ' '.join('%d 0 R' % f for f in flds), days, tag, helv))
    p.save('afforms.pdf', cat)

afforms_pdf()
