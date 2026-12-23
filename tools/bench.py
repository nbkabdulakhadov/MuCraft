"""Times MuCraft against mutool: whole processes, both writing real files.

usage: tools/bench.py [-n RUNS] [-f ppm,png,txt,merge,optimize] [-i] [FILE...]

Best of RUNS runs each. `-i` also times 3000x2000 test images made with Pillow. `merge` puts all files
into one, `optimize` makes each smaller without loss; both say how large the results are.
Output goes to /dev/shm, so the disk is not measured. $MUTOOL and $MUCRAFT name the programs.
"""
import glob, os, random, shutil, subprocess, sys, tempfile, time

M = os.environ.get('MUTOOL', 'reference/mupdf/build/release/mutool')
C = os.environ.get('MUCRAFT', 'target/release/mucraft')
# What gives each program its smallest files without loss.
SMALL = {M: ['clean', '-gggg', '-Z', '-z', '-f', '-i'], C: ['clean', '-O']}


def pin():
    """Merging and rewriting have no option for the number of threads: one core has room for one."""
    os.sched_setaffinity(0, sorted(os.sched_getaffinity(0))[-1:])


def best(cmd, out, n, before=None):
    b = 1e9
    for _ in range(n):
        for f in glob.glob(out + '/*'):
            os.remove(f)
        t = time.perf_counter()
        r = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, preexec_fn=before)
        b = min(b, time.perf_counter() - t)
    return b * 1000 if r.returncode == 0 and os.listdir(out) else float('nan')


def images(d):
    from PIL import Image
    random.seed(1)
    w, h = 3000, 2000

    def noise(a, b):
        return Image.frombytes('RGB', (a, b), random.randbytes(a * b * 3)).resize((w, h), Image.BICUBIC)
    im = Image.blend(Image.blend(noise(12, 8), noise(150, 100), .35), noise(1500, 1000), .15)
    im.save(d + '/420.jpg', quality=90, subsampling=2)
    im.save(d + '/444.jpg', quality=90, subsampling=0)
    im.convert('L').save(d + '/grey.jpg', quality=90)
    im.save(d + '/progressive.jpg', quality=90, progressive=True)
    im.save(d + '/lossy.jp2', irreversible=True, quality_mode='rates', quality_layers=[20])
    im.save(d + '/lossless.jp2')
    im.save(d + '/rgb.png')
    im.save(d + '/lzw.tif', compression='tiff_lzw')
    im.save(d + '/deflate.tif', compression='tiff_deflate')
    return sorted(glob.glob(d + '/*'))


def main():
    a = sys.argv[1:]
    runs, fmts, files, img = 7, ['ppm', 'png', 'txt'], [], False
    while a:
        x = a.pop(0)
        if x == '-n':
            runs = int(a.pop(0))
        elif x == '-f':
            fmts = a.pop(0).split(',')
        elif x == '-i':
            img = True
        else:
            files.append(x)
    tmp = tempfile.mkdtemp(prefix='mcbench', dir='/dev/shm')
    out = tmp + '/out'
    os.mkdir(out)
    try:
        if not files:
            files = sorted(glob.glob('tests/corpus/*.pdf'))
        jobs = [(f, '150', x) for x in fmts if x not in ('merge', 'optimize') for f in files]
        if img:
            os.mkdir(tmp + '/img')
            jobs += [(f, '72', 'ppm') for f in images(tmp + '/img')]
        print(f'{"file":42} {"out":4} {"mutool":>9} {"1 thread":>9} {"default":>9}   speed-up')
        for f, dpi, x in jobs:
            o = out + ('/p.txt' if x == 'txt' else '/p%d.' + x)
            args = ['draw', '-r', dpi, '-F', x, '-o', o]
            m = best([M, *args, '-q', f], out, runs)
            c1 = best([C, *args, '-T', '1', f], out, runs)
            c = best([C, *args, f], out, runs)
            print(f'{os.path.basename(f)[:42]:42} {x:4} {m:9.1f} {c1:9.1f} {c:9.1f}   {m / c1:5.2f}x {m / c:6.2f}x', flush=True)
        work = [('merge', files)] * ('merge' in fmts) + [('optimize', [f]) for f in files] * ('optimize' in fmts)
        for x, fs in work:
            o, times, sizes = out + '/o.pdf', [], []
            for program, before in ((M, pin), (C, pin), (C, None)):
                cmd = [program, 'merge', '-o', o, *fs] if x == 'merge' else [program, *SMALL[program], *fs, o]
                times.append(best(cmd, out, runs, before))
                sizes.append(os.path.getsize(o) if os.path.exists(o) else 0)
            m, c1, c = times
            name = f'{len(fs)} files' if x == 'merge' else os.path.basename(fs[0])
            before = sum(map(os.path.getsize, fs))
            print(f'{name[:42]:42} {x[:4]} {m:9.1f} {c1:9.1f} {c:9.1f}   {m / c1:5.2f}x {m / c:6.2f}x   size: {100 * sizes[0] / before:.1f} % {100 * sizes[1] / before:.1f} %', flush=True)
    finally:
        shutil.rmtree(tmp)


main()
