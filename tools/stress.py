#!/usr/bin/env python3
"""MuCraft and mutool under stress: how long, how much memory, and whether they survive.

usage: tools/stress.py [-j JOBS] [-t WORDS] huge
       tools/stress.py [-j JOBS] [-l SECONDS] files FOLDER...

  huge   very large PDF files that are made here (in out/stress, 1 GB): the time and the most memory of
         opening, drawing one page, text, optimizing and merging. -t: only tasks whose names have a word
  files  draws pages 1 to 3 of every PDF file at 72 dpi and says how long all take, the middle one, 99 of
         100 and the slowest, the most memory, and which crash or take longer than SECONDS (60)

Both get one thread; MuCraft is also timed as it comes. Output goes to /dev/shm. $MUTOOL and $MUCRAFT
name the programs.
"""
import concurrent.futures as cf, getopt, multiprocessing as mp, os, random, resource, shutil, signal, subprocess, sys, tempfile, threading, time, zlib

M = os.environ.get('MUTOOL', 'reference/mupdf/build/release/mutool')
C = os.environ.get('MUCRAFT', 'target/release/mucraft')
WORDS = 'the page of a report that has many lines and words which are not the same on every one'.split()


def run(cmd, limit):
    """(seconds, processor seconds, most memory in MB, how it ended)"""
    t = time.perf_counter()
    p = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    late = threading.Timer(limit, p.kill)
    late.start()
    _, status, u = os.wait4(p.pid, 0)
    p.returncode = 0
    s = time.perf_counter() - t
    alive = late.is_alive()
    late.cancel()
    code = os.waitstatus_to_exitcode(status)
    end = 'too long' if code == -signal.SIGKILL and not alive else signal.Signals(-code).name if code < 0 else 'panic' if code == 101 else code
    return s, u.ru_utime + u.ru_stime, u.ru_maxrss / 1024, end


def write(path, pages, image=None):
    """A PDF file of pages: each a content stream. Pages stand in a tree of 100 to a node."""
    with open(path, 'wb') as f:
        at, n = {}, len(pages)
        nodes = (n + 99) // 100

        def obj(i, d, stream=None):
            at[i] = f.tell()
            f.write(b'%d 0 obj\n' % i + d + (b'\nstream\n' + stream + b'\nendstream' if stream is not None else b'') + b'\nendobj\n')
        f.write(b'%PDF-1.5\n')
        first, tree = 5, 5 + 2 * n
        obj(1, b'<</Type/Catalog/Pages 2 0 R>>')
        obj(2, b'<</Type/Pages/Count %d/Kids[%s]>>' % (n, b' '.join(b'%d 0 R' % (tree + k) for k in range(nodes))))
        obj(3, b'<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>')
        if image:
            obj(4, b'<</Type/XObject/Subtype/Image/Width %d/Height %d/ColorSpace/DeviceRGB/BitsPerComponent 8/Filter/FlateDecode/Length %d>>' % (*image[:2], len(image[2])), image[2])
        else:
            obj(4, b'null')
        for i, c in enumerate(pages):
            c = zlib.compress(c, 6)
            obj(first + 2 * i, b'<</Type/Page/Parent %d 0 R/MediaBox[0 0 595 842]/Resources<</Font<</F 3 0 R>>/XObject<</I 4 0 R>>>>/Contents %d 0 R>>' % (tree + i // 100, first + 2 * i + 1))
            obj(first + 2 * i + 1, b'<</Filter/FlateDecode/Length %d>>' % len(c), c)
        for k in range(nodes):
            kids = range(k * 100, min(n, k * 100 + 100))
            obj(tree + k, b'<</Type/Pages/Parent 2 0 R/Count %d/Kids[%s]>>' % (len(kids), b' '.join(b'%d 0 R' % (first + 2 * i) for i in kids)))
        end, x = tree + nodes, f.tell()
        f.write(b'xref\n0 %d\n0000000000 65535 f \n' % end + b''.join(b'%010d 00000 n \n' % at[i] for i in range(1, end)) + b'trailer\n<</Size %d/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n' % (end, x))


def make(d):
    random.seed(1)

    def text(i, lines=45):
        out = [b'BT /F 10 Tf 60 780 Td 14 TL (Page %d) Tj T*' % (i + 1)]
        out += [b'(%s) Tj T*' % ' '.join(random.choices(WORDS, k=14)).encode() for _ in range(lines)]
        return b'\n'.join(out) + b' ET'

    def paths(n):
        r = random.random
        return b'\n'.join(b'%.2f %.2f %.2f rg %.1f %.1f m %.1f %.1f %.1f %.1f %.1f %.1f c f' % (r(), r(), r(), *(v for _ in range(4) for v in (r() * 595, r() * 842))) if i % 4 == 0 else
                          b'%.1f %.1f m %.1f %.1f l S' % (r() * 595, r() * 842, r() * 595, r() * 842) for i in range(n))
    row = [bytes(random.getrandbits(8) for _ in range(300)) * 200 for _ in range(16)]
    z = zlib.compressobj(1)
    picture = b''.join(z.compress(row[y // 64 % 16]) for y in range(20_000)) + z.flush()
    for name, what in {
        'pages.pdf': lambda p: write(p, [text(i) for i in range(100_000)]),
        'paths.pdf': lambda p: write(p, [paths(1_000_000)]),
        'picture.pdf': lambda p: write(p, [b'595 0 0 842 0 0 cm /I Do'], (20_000, 20_000, picture)),
        'text.pdf': lambda p: write(p, [text(0, 500_000)]),
    }.items():
        if not os.path.exists(f'{d}/{name}'):
            what(f'{d}/{name}.part')
            os.rename(f'{d}/{name}.part', f'{d}/{name}')
    for i in range(1000):
        if not os.path.exists(f'{d}/small/{i:04}.pdf'):
            os.makedirs(f'{d}/small', exist_ok=True)
            write(f'{d}/small/{i:04}.pdf', [text(i) for _ in range(10)])


def huge(words):
    d = 'out/stress'
    os.makedirs(d, exist_ok=True)
    # In a process of its own: what this one has counts as the memory of those that it starts.
    m = mp.Process(target=make, args=(d,))
    m.start()
    m.join()
    small = [f'{d}/small/{i:04}.pdf' for i in range(1000)]
    o = tempfile.mkdtemp(prefix='mcstress', dir='/dev/shm')
    draw = lambda f, p, *a: ['draw', '-r', '72', '-F', 'ppm', '-o', f'{o}/p.ppm', *a, f'{d}/{f}', p]
    txt = lambda f, *a: ['draw', '-F', 'txt', '-o', f'{o}/t.txt', *a, f'{d}/{f}']
    jobs = {
        '100 000 pages: drawing the last page': lambda *a: draw('pages.pdf', '100000', *a),
        '100 000 pages: text of all': lambda *a: txt('pages.pdf', *a),
        '100 000 pages: drawing 1000 pages': lambda *a: draw('pages.pdf', '1-1000', *a),
        '100 000 pages: optimizing': None,
        '1000 files of 10 pages: merging': None,
        'one page with a million paths': lambda *a: draw('paths.pdf', '1', *a),
        'one page with 500 000 lines of text': lambda *a: draw('text.pdf', '1', *a),
        'a picture of 400 megapixels': lambda *a: draw('picture.pdf', '1', *a),
    }
    small_of = {M: ['clean', '-gggg', '-Z', '-z', '-f', '-i'], C: ['clean', '-O']}
    for f in ('pages', 'paths', 'text', 'picture'):
        print(f'{f}.pdf: {os.path.getsize(f"{d}/{f}.pdf") / 1e6:.0f} MB', end='  ')
    print()
    try:
        for name, args in jobs.items():
            if words and not any(w in name for w in words):
                continue
            row = []
            for program, one in ((M, True), (C, True), (C, False)):
                if args:
                    cmd = [program, *args(*(['-T', '1'] if program == C and one else ['-q'] if program == M else []))]
                elif 'merging' in name:
                    cmd = [program, 'merge', '-o', f'{o}/m.pdf', *small]
                else:
                    cmd = [program, *small_of[program], f'{d}/pages.pdf', f'{o}/c.pdf']
                if one and not args:
                    cmd = ['taskset', '-c', str(max(os.sched_getaffinity(0))), *cmd]
                s, _, mb, end = run(cmd, 600)
                made = sum(e.stat().st_size for e in os.scandir(o))
                row.append(f'{s:8.2f} s {mb:6.0f} MB' + (f' {end}' if end else f' ({made / 1e6:.0f} MB out)'))
                for e in os.scandir(o):
                    os.remove(e)
            print(f'{name:40} mutool {row[0]}   1 thread {row[1]}   default {row[2]}', flush=True)
    finally:
        shutil.rmtree(o)


def files(folders, jobs, limit):
    fs = sorted(os.path.join(d, f) for x in folders for d, _, n in os.walk(x) for f in n if f.lower().endswith('.pdf'))
    o = tempfile.mkdtemp(prefix='mcstress', dir='/dev/shm')

    def one(program, i):
        out = f'{o}/{threading.get_ident()}'
        os.makedirs(out, exist_ok=True)
        return run([program, 'draw', '-r', '72', '-F', 'ppm', '-o', f'{out}/%d.ppm', *(['-T', '1'] if program == C else ['-q']), fs[i], '1-3'], limit)
    try:
        for name, program in (('mutool', M), ('mucraft', C)):
            t = time.perf_counter()
            with cf.ThreadPoolExecutor(jobs) as pool:
                got = list(pool.map(lambda i: one(program, i), range(len(fs))))
            t = time.perf_counter() - t
            wall, mem = sorted(g[0] for g in got), sorted(g[2] for g in got)
            at = lambda v, p: v[min(len(v) - 1, int(len(v) * p))]
            print(f'{name}: {len(fs)} files in {t:.0f} s, {sum(g[1] for g in got):.0f} s of processor; middle {at(wall, .5) * 1000:.0f} ms, 99 % {at(wall, .99) * 1000:.0f} ms, '
                  f'99.9 % {at(wall, .999) * 1000:.0f} ms, slowest {wall[-1]:.1f} s; memory: middle {at(mem, .5):.0f} MB, 99 % {at(mem, .99):.0f} MB, most {mem[-1]:.0f} MB')
            bad = [(g[3], f) for g, f in zip(got, fs) if isinstance(g[3], str)]
            print(f'  crashed or too long: {len(bad)}', *(f'\n    {e}: {f}' for e, f in bad[:40]))
            slow = sorted(((g[0], g[2], f) for g, f in zip(got, fs)), reverse=True)[:5]
            print(*(f'    {s:.1f} s, {m:.0f} MB: {f}\n' for s, m, f in slow), sep='', end='', flush=True)
    finally:
        shutil.rmtree(o)


def main():
    o, a = getopt.getopt(sys.argv[1:], 'j:l:t:h')
    o = dict(o)
    if '-h' in o or not a:
        return print(__doc__)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    if a[0] == 'huge':
        huge([w for w in o.get('-t', '').split(',') if w])
    else:
        files(a[1:], int(o.get('-j', 4)), float(o.get('-l', 60)))


if __name__ == '__main__':
    main()
