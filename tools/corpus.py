#!/usr/bin/env python3
"""Fetches the files that MuCraft is tested with. They are not in the repository:
tools/corpus/*.txt only say where each one is and what its SHA-256 is.

usage: tools/corpus.py fetch [-d DIR] [SET...]     download what is missing, check the rest
       tools/corpus.py make [large]                write the lists anew (after changing what is picked)

Sets: pdfjs (Mozilla pdf.js), pdfium and pdfium-tests (PDFium), govdocs (Govdocs1, papers of US
authorities), commoncrawl (PDF files of the web, spread over the programs that made them), large
(7000 more of the last two; with it there are over 10 000 files), and small, a piece of the first
three for every commit. All but small and large by default. DIR is $MUCRAFT_CORPUS, else out/corpus.

A list is made of lines "@ KIND URL", where KIND is raw (a file is at URL + its name), tgz or zip
(the files are in the archive; of a zip only those named are downloaded), each followed by lines
"SHA256 SIZE NAME" (the first 32 digits of the sum).
"""
import csv, hashlib, io, json, os, re, struct, sys, tarfile, time, urllib.parse, urllib.request, zlib
from concurrent.futures import ThreadPoolExecutor

LISTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'corpus')
PDFJS = '79cabe3657648676ceaeb76d3677fd1abff73e77'
PDFIUM = '8d5c0188b697848fd4f2c11e70f9674108efda7f'
PDFIUM_TESTS = '0c0508abcde2b9a24e6272e80ff87859a4de68ed'
CORPORA = 'https://digitalcorpora.s3.amazonaws.com/corpora/files/'


def get(url, span=None):
    for wait in (1, 4, 15, 0):
        try:
            head = {'User-Agent': 'corpus-fetch/1'}
            if span:
                head['Range'] = f'bytes={span[0]}-{span[1] - 1}' if span[0] >= 0 else f'bytes={span[0]}'
            with urllib.request.urlopen(urllib.request.Request(url, headers=head), timeout=120) as r:
                return r.read()
        except urllib.error.HTTPError as e:
            if e.code < 500 and e.code != 429 or not wait:
                raise
        except OSError:
            if not wait:
                raise
        time.sleep(wait)


def digest(data):
    return hashlib.sha256(data).hexdigest()[:32]


def local(name):
    """The name that a file gets here: one folder for a set, no odd characters."""
    return re.sub(r'[^A-Za-z0-9._+-]', '_', name)


class Zip:
    """A zip archive on a server, read in pieces."""

    def __init__(self, url):
        self.url, self.entries = url, {}
        tail = get(url, (-70000, 0))
        at = tail.rfind(b'PK\5\6')
        size, start = struct.unpack_from('<II', tail, at + 12)
        if start == 0xFFFFFFFF or size == 0xFFFFFFFF:
            at64 = tail.rfind(b'PK\6\6')
            size, start = struct.unpack_from('<QQ', tail, at64 + 40)
        d, p = get(url, (start, start + size)), 0
        while d[p:p + 4] == b'PK\1\2':
            method, = struct.unpack_from('<H', d, p + 10)
            csize, usize, n, x, c = struct.unpack_from('<IIHHH', d, p + 20)
            offset, = struct.unpack_from('<I', d, p + 42)
            name = d[p + 46:p + 46 + n].decode('utf8', 'replace')
            self.entries[name] = (method, csize, usize, offset)
            p += 46 + n + x + c

    def read(self, name):
        method, csize, _, offset = self.entries[name]
        d = get(self.url, (offset, offset + csize + 600 + len(name)))
        n, x = struct.unpack_from('<HH', d, 26)
        d = d[30 + n + x:][:csize]
        return zlib.decompress(d, -15) if method == 8 else d


def read_list(path):
    """The parts of a list: (kind, url, {name: (sum, size)})."""
    parts = []
    for line in open(path, encoding='utf8'):
        line = line.rstrip('\n')
        if line.startswith('@ '):
            _, kind, url = line.split(' ', 2)
            parts.append((kind, url, {}))
        elif line and not line.startswith('#'):
            s, size, name = line.split(' ', 2)
            parts[-1][2][name] = (s, int(size))
    return parts


def files_of(kind, url, names, pool):
    """Yields (name, data or None) of the named files."""
    if kind == 'tgz':
        with tarfile.open(fileobj=io.BytesIO(get(url)), mode='r:gz') as t:
            for m in t:
                if m.isfile() and m.name in names:
                    yield m.name, t.extractfile(m).read()
        return
    read = Zip(url).read if kind == 'zip' else lambda n: get(url + urllib.parse.quote(n))

    def one(n):
        try:
            return n, read(n)
        except Exception as e:
            print(f'{n}: {e}', file=sys.stderr)
            return n, None
    yield from pool.map(one, names)


def fetch(sets, to):
    bad = 0
    with ThreadPoolExecutor(16) as pool:
        for s in sets:
            d = os.path.join(to, s)
            os.makedirs(d, exist_ok=True)
            have = new = 0
            for kind, url, names in read_list(f'{LISTS}/{s}.txt'):
                want = {}
                for n, (total, size) in names.items():
                    p = f'{d}/{local(n)}'
                    if os.path.exists(p) and os.path.getsize(p) == size and digest(open(p, 'rb').read()) == total:
                        have += 1
                    else:
                        want[n] = total
                if not want:
                    continue
                for n, data in files_of(kind, url, want, pool):
                    if data is None or digest(data) != want[n]:
                        bad += 1
                        print(f'{s}/{n}: {"missing" if data is None else "not the file it was"}', file=sys.stderr)
                        continue
                    with open(f'{d}/{local(n)}', 'wb') as f:
                        f.write(data)
                    new += 1
            print(f'{s}: {have + new} files ({new} downloaded)')
    return bad


def write_list(name, about, parts):
    """Parts as read_list gives them, or with the files themselves in place of (sum, size)."""
    parts = [(kind, url, {n: d if isinstance(d, tuple) else (digest(d), len(d)) for n, d in files.items()}) for kind, url, files in parts]
    with open(f'{LISTS}/{name}.txt', 'w', encoding='utf8') as f:
        f.write(f'# {about}\n')
        for kind, url, files in parts:
            f.write(f'@ {kind} {url}\n')
            for n, (total, size) in sorted(files.items()):
                f.write(f'{total} {size} {n}\n')
    print(name, sum(len(p[2]) for p in parts), 'files,', sum(d[1] for p in parts for d in p[2].values()) // 1000000, 'MB')


def spread(groups, count):
    """Takes from each group in turn, so that rare ones are in."""
    out, lists = [], [sorted(g) for _, g in sorted(groups.items())]
    while len(out) < count and any(lists):
        for g in lists:
            if g and len(out) < count:
                out.append(g.pop(0))
    return out


def make_large():
    """Keeps the files, too: they are 3 GB."""
    pool, parts, to = ThreadPoolExecutor(48), [], os.environ.get('MUCRAFT_CORPUS', 'out/corpus') + '/large'
    os.makedirs(to, exist_ok=True)
    web = CORPORA + 'CC-MAIN-2021-31-PDF-UNTRUNCATED/zipfiles/'
    for url, count in [(f'{CORPORA}govdocs1/zipfiles/{n:03}.zip', 200) for n in range(50, 1000, 60)] + [(f'{web}{n}000-{n}999/{n}500.zip', 550) for n in range(1, 8)]:
        z = Zip(url)
        names = sorted(n for n, e in z.entries.items() if n.lower().endswith('.pdf') and e[2] < 2e6)[:count]
        files = {}
        for n, d in files_of('zip', url, names, pool):
            if d:
                files[n] = digest(d), len(d)
                with open(f'{to}/{local(n)}', 'wb') as f:
                    f.write(d)
        parts.append(('zip', url, files))
    write_list('large', 'More files of Govdocs1 and Common Crawl (digitalcorpora.org)', parts)


def make():
    pool = ThreadPoolExecutor(16)
    tree = json.loads(get(f'https://api.github.com/repos/mozilla/pdf.js/git/trees/{PDFJS}?recursive=1'))['tree']
    base = 'test/pdfs/'
    raw = ('raw', f'https://raw.githubusercontent.com/mozilla/pdf.js/{PDFJS}/{base}')
    names = [x['path'][len(base):] for x in tree if x['path'].startswith(base) and x['path'].endswith('.pdf') and x['size'] < 8e6]
    pdfjs = {n: d for n, d in files_of(*raw, names, pool) if d}
    write_list('pdfjs', 'Test files of pdf.js (Mozilla)', [(*raw, pdfjs)])

    def archive(url):
        with tarfile.open(fileobj=io.BytesIO(get(url)), mode='r:gz') as t:
            return {m.name: t.extractfile(m).read() for m in t if m.isfile() and m.name.lower().endswith('.pdf') and m.size < 8e6}
    res = f'https://pdfium.googlesource.com/pdfium/+archive/{PDFIUM}/testing/resources.tar.gz'
    pdfium = archive(res)
    write_list('pdfium', 'Test files of PDFium', [('tgz', res, pdfium)])
    url = f'https://pdfium.googlesource.com/pdfium_tests/+archive/{PDFIUM_TESTS}.tar.gz'
    write_list('pdfium-tests', 'Larger test files of PDFium', [('tgz', url, archive(url))])

    small = {n: d for n, d in pdfjs.items() if len(d) < 60000}
    small = {n: small[n] for n in sorted(small)[::6]}
    tiny = {n: pdfium[n] for n in sorted(pdfium)[::6]}
    write_list('small', 'A piece of the other lists, for every commit', [(*raw, small), ('tgz', res, tiny)])

    parts = []
    for n in ('000', '400', '800'):
        url = f'{CORPORA}govdocs1/zipfiles/{n}.zip'
        z = Zip(url)
        names = sorted(n for n, e in z.entries.items() if n.lower().endswith('.pdf') and e[2] < 3e6)[:150]
        parts.append(('zip', url, {n: d for n, d in files_of('zip', url, names, pool) if d}))
    write_list('govdocs', 'Govdocs1: files of US government sites (digitalcorpora.org)', parts)

    web = CORPORA + 'CC-MAIN-2021-31-PDF-UNTRUNCATED/'
    z = Zip(web + 'zipfiles/0000-0999/0000.zip')
    groups = {}
    for row in csv.DictReader(io.StringIO(get(web + 'metadata/pdfinfo-20230324-1k.csv').decode('utf-8-sig'))):
        e = z.entries.get(row['file_name'])
        if e and e[2] < 4e6:
            # "Adobe PDF Library 15.0" and "Adobe PDF Library 9.9" are one program.
            made = re.sub(r'[^a-z ]+.*', '', row['producer'].lower()).strip()
            groups.setdefault(made, []).append(row['file_name'])
    names = spread(groups, 600)
    parts = [('zip', z.url, {n: d for n, d in files_of('zip', z.url, names, pool) if d})]
    write_list('commoncrawl', 'Files of the web (Common Crawl 2021-31, digitalcorpora.org)', parts)


def main():
    a = sys.argv[1:]
    if a[:1] == ['make']:
        return make_large() if a[1:] == ['large'] else make()
    if a[:1] != ['fetch']:
        sys.exit(__doc__)
    to, sets = os.environ.get('MUCRAFT_CORPUS', 'out/corpus'), []
    a = a[1:]
    while a:
        x = a.pop(0)
        if x == '-d':
            to = a.pop(0)
        else:
            sets.append(x)
    sets = sets or sorted(f[:-4] for f in os.listdir(LISTS) if f.endswith('.txt') and f not in ('small.txt', 'large.txt'))
    sys.exit(1 if fetch(sets, to) else 0)


main()
