#!/usr/bin/env python3
"""Runs the fuzz targets of fuzz/ (cargo-fuzz, with a nightly compiler).

usage: tools/fuzz.py [-t SECONDS | -n RUNS] [-j JOBS] [-l LENGTH] [-f] [TARGET...]
       tools/fuzz.py -s DIR        only the files to start from, for OSS-Fuzz (tools/ossfuzz)

Each target starts from files of the test corpus (tools/corpus.py fetch small formats) and from what
it found before, for 60 seconds unless told otherwise. A panic, an input that takes over 20 seconds
and one that needs over 3 GB end a target; the input is then in fuzz/artifacts/TARGET, and
`cargo +nightly fuzz run TARGET FILE` repeats it. The exit code says whether any did.

`-l` is the greatest length of an input (200000), `-f` leaves out the address sanitizer: both make
for many more runs, and what MuCraft can do wrong are mostly panics and endless loops.
"""
import glob, hashlib, os, subprocess, sys, zipfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CORPUS = os.environ.get('MUCRAFT_CORPUS', f'{ROOT}/out/corpus')
TARGETS = ['lexer', 'pdf', 'edit', 'filter', 'codec', 'font', 'office', 'package', 'markup', 'postscript', 'js', 'ecma', 'crypto']
# Which number in front of a file sends it to its decoder (see the targets).
CODECS = {b'\xff\xd8\xff': 0, b'\0\0\0\x0cjP': 1, b'\xff\x4f\xff\x51': 1, b'II\xbc': 2, b'\x97JB2': 3, b'\x89PNG': 6, b'II*\0': 7, b'MM\0*': 7, b'GIF8': 8, b'BM': 9, b'RIFF': 10}
RASTERS = {'tga': 1, 'pcx': 2, 'ras': 3, 'xbm': 4, 'xpm': 5, 'psd': 6, 'pcd': 7, 'pbm': 8, 'ppm': 8}
MARKUP = {'html': 0, 'svg': 1, 'md': 2, 'txt': 3, 'fb2': 4, 'csv': 5, 'mml': 6, 'dxf': 7}


def streams(d):
    """The streams of a PDF file, without looking at what is around them."""
    at = 0
    while (at := d.find(b'stream', at)) >= 0:
        end = d.find(b'endstream', at)
        if end < 0:
            return
        head = d[max(0, d.rfind(b'obj', 0, at)):at]
        yield head, d[at + 6:end].lstrip(b'\r\n')
        at = end + 9


def seeds():
    """(target, data) of every start."""
    for f in sorted(glob.glob(f'{CORPUS}/small/*')) + sorted(glob.glob(f'{CORPUS}/formats/*')):
        d, ext = open(f, 'rb').read(), f.rsplit('.', 1)[-1].lower()
        if len(d) > 120000:
            continue
        if ext == 'pdf':
            yield 'pdf', d
            yield 'lexer', d[:4000]
            yield 'edit', bytes([len(d) % 9]) + d
            for head, s in streams(d):
                n = 0 if b'/FlateDecode' in head else 4 if b'ASCII85' in head else 3 if b'LZW' in head else None
                if n is not None:
                    yield 'filter', bytes([n]) + s
                for k, v in ((b'/DCTDecode', 0), (b'/JPXDecode', 1), (b'/JBIG2Decode', 4)):
                    if k in head:
                        yield 'codec', bytes([v]) + s
                if b'/CCITT' in head:
                    yield 'codec', bytes([5, 255, 4, 191]) + s
                if b'/FlateDecode' in head:
                    try:
                        import zlib
                        s = zlib.decompressobj().decompress(s)
                    except zlib.error:
                        continue
                if s[:4] in (b'\0\1\0\0', b'true', b'OTTO'):
                    yield 'font', b'\0' + s
                elif s[:3] == b'\1\0\4' or b'Type1C' in head:
                    yield 'font', b'\1' + s
                elif s[:4] == b'%!PS' or s[:3] == b'%!F':
                    yield 'font', b'\2' + s
                elif b'begincmap' in s:
                    yield 'font', b'\3' + s
        elif d[:2] == b'PK':
            try:
                z = zipfile.ZipFile(f)
                yield 'package', b''.join(b'\n\0PART ' + n.encode() + b'\n' + z.read(n) for n in z.namelist() if len(z.read(n)) < 60000)
            except (zipfile.BadZipFile, NotImplementedError, RuntimeError):
                pass
        elif ext in MARKUP:
            yield 'markup', bytes([MARKUP[ext]]) + d
        elif ext == 'eps' or d[:2] == b'%!':
            yield 'postscript', d
        elif ext in RASTERS:
            yield 'codec', bytes([11 + 12 * RASTERS[ext]]) + d
        else:
            n = next((v for k, v in CODECS.items() if d.startswith(k)), None)
            yield ('office', d) if n is None else ('codec', bytes([n]) + d)
    for s in scripts():
        yield 'js', s
        yield 'ecma', s


def scripts():
    yield b'let a=[1,2,3].map(x=>x*2);class B{#p=1;get p(){return this.#p}};for(const x of a)new B().p;`${a}`'
    yield b'function*g(){yield* [1,2]};async function f(){await 1;try{throw 1}catch{}finally{}};f();/(a+)(?<n>b)\\1/giu.exec("aab");JSON.parse("{}")'
    yield b'var o={a:1,...{b:2},["c"]:3};var {a,...r}=o;o?.x??=1;label:for(;;){break label};switch(1){case 1:default:};new Map([[1,2n]]);Date.UTC(1,2)'


def main():
    a, limit, jobs, length, build, targets = sys.argv[1:], ['-max_total_time=60'], 1, '200000', [], []
    to, only = f'{ROOT}/fuzz/corpus', False
    while a:
        x = a.pop(0)
        if x == '-t':
            limit = ['-max_total_time=' + a.pop(0)]
        elif x == '-n':
            limit = ['-runs=' + a.pop(0)]
        elif x == '-j':
            jobs = int(a.pop(0))
        elif x == '-l':
            length = a.pop(0)
        elif x == '-f':
            build = ['--sanitizer', 'none', '--target-dir', f'{ROOT}/fuzz/target/fast']
        elif x == '-s':
            to, only = a.pop(0), True
        elif x in TARGETS:
            targets.append(x)
        else:
            sys.exit(__doc__)
    targets = targets or TARGETS
    for t in TARGETS:
        os.makedirs(f'{to}/{t}', exist_ok=True)
    for t, d in seeds():
        with open(f'{to}/{t}/{hashlib.sha256(d).hexdigest()[:20]}', 'wb') as f:
            f.write(d)
    if only:
        return
    subprocess.run(['cargo', '+nightly', 'fuzz', 'build', *build], cwd=ROOT, check=True)

    def one(t):
        cmd = ['cargo', '+nightly', 'fuzz', 'run', *build, t, '--', *limit, '-timeout=20', '-rss_limit_mb=3000', '-max_len=' + length, '-print_final_stats=1', '-verbosity=0']
        r = subprocess.run(cmd, cwd=ROOT, env={**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}, capture_output=True, text=True, errors='replace')
        runs = next((l.split()[-1] for l in r.stderr.splitlines() if 'number_of_executed_units' in l), '?')
        why = [l for l in r.stderr.splitlines() if 'panicked at' in l or 'ERROR: ' in l or 'Test unit written' in l]
        print(f'{t}: {runs} runs, ' + ('ok' if r.returncode == 0 else 'FAILED\n  ' + '\n  '.join(why[:4])), flush=True)
        return r.returncode
    with ThreadPoolExecutor(jobs) as pool:
        sys.exit(1 if any(list(pool.map(one, targets))) else 0)


main()
