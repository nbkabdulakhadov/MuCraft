#!/usr/bin/env python3
"""Draws the pages of many PDF files with MuCraft, MuPDF and PDFium and says whether MuCraft is right.

usage: tools/pixeldiff.py [-r DPI] [-n PAGES] [-j JOBS] [-o DIR] [-a] [--known FILE] [--learn] FILE|DIR...

Two programs that were written apart rarely make the same mistake, so a page passes when it is as
MuPDF or as PDFium draws it: a mean difference of at most 10 of 255. Where the two differ from each
other, a page need not be nearer to one than they are to each other. The run passes when every page
does, no file crashes, hangs (60 s) or takes more than 4 GB, and MuCraft is on average nearer to each
of the two than they are to each other.

  -n  that many pages of each file (3)        -r  resolution (72)
  -o  where the report goes (out/pixeldiff): report.tsv, all pages, worst first; failed pages as
      pictures of MuPDF | PDFium | MuCraft. -a keeps those of all pages
  --known  pages that may fail, as "NAME PAGE REASON" without folders; those that no longer do are told
  --learn  writes the failures to that file

Needs numpy, pillow, pymupdf and pypdfium2 (pip install); both libraries only run as black boxes, and
what they draw is kept in DIR/reference for the next run. $MUCRAFT names the program
(target/release/mucraft).
"""
import hashlib, os, resource, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor

LIMIT, SECONDS, MEMORY = 10.0, 60, 4 << 30
# Larger pages, in pixels, are drawn but not compared.
LARGE = 40_000_000
ENGINES = ('mupdf', 'pdfium')


def draw_reference(engine, path, dpi, count, out):
    """In a process of its own: pages as PNG files, and how many there are."""
    from PIL import Image
    if engine == 'mupdf':
        import pymupdf
        pymupdf.TOOLS.mupdf_display_errors(False)
        doc = pymupdf.open(path, filetype='pdf')
        if doc.needs_pass and not doc.authenticate(''):
            return print('0 locked')
        n = doc.page_count

        def size(i):
            return doc[i].rect.width, doc[i].rect.height

        def page(i):
            p = doc[i].get_pixmap(dpi=dpi, alpha=False)
            return Image.frombytes('RGB', (p.width, p.height), p.samples)
    else:
        import pypdfium2
        doc = pypdfium2.PdfDocument(path)
        doc.init_forms()
        n = len(doc)

        def size(i):
            return doc[i].get_size()

        def page(i):
            return doc[i].render(scale=dpi / 72, rev_byteorder=True).to_pil().convert('RGB')
    print(n, flush=True)
    for i in range(min(n, count)):
        try:
            w, h = size(i)
            if w * h * (dpi / 72) ** 2 > LARGE:
                continue
            page(i).save(f'{out}-{i + 1}.{os.getpid()}', 'PNG', compress_level=1)
            os.replace(f'{out}-{i + 1}.{os.getpid()}', f'{out}-{i + 1}.png')
        except Exception as e:
            print(f'page {i + 1}: {e}', file=sys.stderr)


def limits():
    resource.setrlimit(resource.RLIMIT_AS, (MEMORY, MEMORY))
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


def run(cmd, seconds):
    try:
        r = subprocess.run(cmd, capture_output=True, timeout=seconds, preexec_fn=limits)
        return r.returncode, r.stdout.decode('utf8', 'replace'), r.stderr.decode('utf8', 'replace')
    except subprocess.TimeoutExpired as e:
        return 'timeout', (e.stdout or b'').decode('utf8', 'replace'), ''


def load(path):
    import numpy as np
    from PIL import Image
    Image.MAX_IMAGE_PIXELS = None
    with Image.open(path) as im:
        if im.width * im.height > LARGE:
            return None
        return np.asarray(im.convert('RGB'), dtype=np.int16)


def diff(a, b):
    """The mean difference of two pictures, or None when their sizes differ by more than rounding."""
    import numpy as np
    if abs(a.shape[0] - b.shape[0]) > 2 or abs(a.shape[1] - b.shape[1]) > 2:
        return None
    h, w = min(a.shape[0], b.shape[0]), min(a.shape[1], b.shape[1])
    return float(np.abs(a[:h, :w] - b[:h, :w]).mean())


class Check:
    def __init__(self, program, dpi, count, out, keep):
        self.program, self.dpi, self.count, self.out, self.keep = program, dpi, count, out, keep
        os.makedirs(f'{out}/reference', exist_ok=True)
        os.makedirs(f'{out}/pages', exist_ok=True)

    def reference(self, engine, path, key):
        """(pages or None when it cannot open the file, pictures by page)"""
        base = f'{self.out}/reference/{key}-{engine}-{self.dpi}'
        note = f'{base}-{self.count}.txt'
        if not os.path.exists(note):
            code, said, _ = run([sys.executable, '-I', os.path.abspath(__file__), '--draw', engine, path, str(self.dpi), str(self.count), base], SECONDS)
            with open(f'{note}.{os.getpid()}-{id(path)}', 'w') as f:
                f.write(said.strip() or f'failed {code}')
            os.replace(f.name, note)
        said = open(note).read().split()
        n = int(said[0]) if said[0].isdigit() else None
        pics = {}
        for i in range(1, min(n or 0, self.count) + 1):
            if os.path.exists(f'{base}-{i}.png'):
                pics[i] = load(f'{base}-{i}.png')
        return n, pics

    def file(self, name, path):
        """Rows (file, page, status, to MuPDF, to PDFium, between them, seconds)."""
        with open(path, 'rb') as f:
            key = hashlib.sha256(f.read()).hexdigest()[:24]
        (n1, mu), (n2, pd) = (self.reference(e, path, key) for e in ENGINES)
        # Not by the sum: some files are in the collections twice.
        work = f'{self.out}/pages/{hashlib.sha256(name.encode()).hexdigest()[:24]}'
        start = time.time()
        code, _, err = run([self.program, 'draw', '-T', '2', '-r', str(self.dpi), '-F', 'ppm', '-o', f'{work}-%d.ppm', path, f'1-{self.count}'], SECONDS)
        took = time.time() - start
        rows, last = [], max([0, *mu, *pd])
        if code == 'timeout' or code not in (0, 1, 2) or 'panicked' in err:
            rows.append((name, 0, f'crash ({code})', None, None, None, took))
        for i in range(1, self.count + 1):
            ours = f'{work}-{i}.ppm'
            if not os.path.exists(ours):
                if i <= last:
                    # One of the others alone may be wrong to show something.
                    missing = (n1 or 0) >= i and (n2 or 0) >= i
                    rows.append((name, i, 'not drawn' if missing else 'only one draws it', None, None, None, took))
                continue
            pic = load(ours)
            if pic is None:
                os.remove(ours)
                rows.append((name, i, 'too large to compare', None, None, None, took))
                continue
            a = diff(pic, mu[i]) if i in mu else None
            b = diff(pic, pd[i]) if i in pd else None
            c = diff(mu[i], pd[i]) if i in mu and i in pd else None
            near = [x for x in (a, b) if x is not None]
            if not near:
                status = 'other size' if i in mu or i in pd else 'only we draw it'
            elif min(near) <= LIMIT or c is not None and min(near) <= c:
                status = 'ok'
            else:
                status = 'differs' if i in mu and i in pd else 'differs from the only other'
            if self.keep or status in ('differs', 'other size', 'differs from the only other'):
                self.picture(f'{self.out}/pages/{name.replace("/", "_")}-{i}.png', [mu.get(i), pd.get(i), pic])
            os.remove(ours)
            rows.append((name, i, status, a, b, c, took))
        return rows

    @staticmethod
    def picture(path, pics):
        from PIL import Image
        ims = [Image.fromarray(p.astype('uint8')) if p is not None else Image.new('RGB', (60, 60), 'red') for p in pics]
        im = Image.new('RGB', (sum(i.width + 8 for i in ims), max(i.height for i in ims)), (90, 90, 200))
        x = 0
        for i in ims:
            im.paste(i, (x, 0))
            x += i.width + 8
        im.save(path)


def main():
    a = sys.argv[1:]
    if a[:1] == ['--draw']:
        return draw_reference(a[1], a[2], int(a[3]), int(a[4]), a[5])
    dpi, count, jobs, out, keep, known_file, learn, files = 72, 3, max(1, (os.cpu_count() or 2) * 3 // 4), 'out/pixeldiff', False, None, False, []
    while a:
        x = a.pop(0)
        if x == '-r':
            dpi = int(a.pop(0))
        elif x == '-n':
            count = int(a.pop(0))
        elif x == '-j':
            jobs = int(a.pop(0))
        elif x == '-o':
            out = a.pop(0)
        elif x == '-a':
            keep = True
        elif x == '--known':
            known_file = a.pop(0)
        elif x == '--learn':
            learn = True
        elif os.path.isdir(x):
            files += [(os.path.relpath(os.path.join(d, f), os.path.dirname(x.rstrip('/')) or '.'), os.path.join(d, f)) for d, _, fs in os.walk(x) for f in fs if f.lower().endswith('.pdf')]
        elif x.startswith('-'):
            sys.exit(__doc__)
        else:
            files.append((os.path.basename(x), x))
    if not files:
        sys.exit(__doc__)
    check = Check(os.environ.get('MUCRAFT', 'target/release/mucraft'), dpi, count, out, keep)
    rows, done = [], 0
    with ThreadPoolExecutor(jobs) as pool:
        for r in pool.map(lambda f: check.file(*f), sorted(files)):
            rows += r
            done += 1
            if sys.stderr.isatty() or done % 500 == 0:
                print(f'\r{done}/{len(files)}', end='\n' if done == len(files) else '', file=sys.stderr, flush=True)
    near = {id(r): min([x for x in r[3:5] if x is not None], default=None) for r in rows}
    bad_kind = lambda s: s.startswith('crash') or s in ('not drawn', 'differs', 'other size', 'differs from the only other')
    rows.sort(key=lambda r: (not bad_kind(r[2]), -(near[id(r)] if near[id(r)] is not None else 256), r[0], r[1]))
    num = lambda x: '-' if x is None else f'{x:.2f}'
    with open(f'{out}/report.tsv', 'w') as f:
        f.write('file\tpage\tstatus\tto MuPDF\tto PDFium\tbetween them\tseconds\n')
        for r in rows:
            f.write('\t'.join([r[0], str(r[1]), r[2], *map(num, r[3:])]) + '\n')

    page = lambda r: (os.path.basename(r[0]), r[1])
    known = {}
    if known_file and os.path.exists(known_file):
        for line in open(known_file, encoding='utf8'):
            if line.strip() and not line.startswith('#'):
                n, p, why = line.rstrip('\n').split('\t')
                known[n, int(p)] = why
    bad = [r for r in rows if bad_kind(r[2])]
    fresh = [r for r in bad if page(r) not in known]
    values = [near[id(r)] for r in rows if near[id(r)] is not None]
    print(f'{len(files)} files, {len(values)} pages compared; to the nearer of the two: mean {sum(values) / max(1, len(values)):.2f}, median {sorted(values)[len(values) // 2] if values else 0:.2f}, {sum(v > LIMIT for v in values)} above {LIMIT:g}')
    both = [r[3:6] for r in rows if None not in r[3:6]]
    means = [sum(c) / len(both) for c in zip(*both)] or [0, 0, 0]
    print('on average MuCraft to MuPDF {:.2f}, to PDFium {:.2f}; between those {:.2f}'.format(*means))
    kinds = {}
    for r in rows:
        kinds[r[2]] = kinds.get(r[2], 0) + 1
    print(', '.join(f'{k}: {v}' for k, v in sorted(kinds.items(), key=lambda x: -x[1])))
    for r in fresh[:40]:
        print(f'FAIL {r[0]} page {r[1]}: {r[2]}; to MuPDF {num(r[3])}, to PDFium {num(r[4])}, between them {num(r[5])}')
    if len(fresh) > 40:
        print(f'... {len(fresh) - 40} more in {out}/report.tsv')
    failing, seen = {page(r) for r in bad}, {page(r)[0] for r in rows}
    for k in sorted(known):
        if k not in failing and k[0] in seen:
            print(f'no longer fails: {k[0]} page {k[1]} ({known[k]})')
    if learn and known_file:
        with open(known_file, 'w', encoding='utf8') as f:
            f.write('# Pages that may differ: file, page, why. Written by tools/pixeldiff.py --learn.\n')
            for k, why in sorted({page(r): r[2] for r in bad}.items()):
                f.write(f'{k[0]}\t{k[1]}\t{known.get(k, why)}\n')
        fresh = []
    ok = not fresh and max(means[:2]) <= means[2]
    print('PASS' if ok else 'FAIL')
    sys.exit(0 if ok else 1)


main()
