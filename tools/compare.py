"""Render pages with MuCraft and mutool, report mean abs diff and timings."""
import subprocess, sys, time, os
from PIL import Image, ImageChops, ImageStat
M = 'reference/mupdf/build/release/mutool'
C = 'target/release/mucraft'
out = 'out/cmp'
os.makedirs(out, exist_ok=True)
dpi = sys.argv[1] if len(sys.argv) > 1 else '72'
files = sys.argv[2:] or sorted(f for f in os.listdir("tests/corpus") if f.endswith(".pdf"))
files = [f if "/" in f else "tests/corpus/" + f for f in files]
for f in files:
    path = f
    base = os.path.basename(path)[:-4]
    for page in (['1'] if 'gen' in path else ['1', '2', '3']):
        a = f'{out}/{base}-{page}-mu.png'; b = f'{out}/{base}-{page}-mc.png'
        t = time.time(); r1 = subprocess.run([M, 'draw', '-q', '-r', dpi, '-o', a, path, page], capture_output=True); t1 = time.time() - t
        if r1.returncode != 0 or not os.path.exists(a):
            break
        t = time.time(); r2 = subprocess.run([C, 'draw', '-r', dpi, '-o', b, path, page], capture_output=True, timeout=120); t2 = time.time() - t
        if not os.path.exists(b):
            print(f'{base} p{page}: MUCRAFT FAILED {r2.stderr[-300:]}'); continue
        ia = Image.open(a).convert('RGB'); ib = Image.open(b).convert('RGB')
        if ia.size != ib.size:
            print(f'{base} p{page}: size mismatch mu={ia.size} mc={ib.size}'); ib = ib.resize(ia.size)
        d = ImageChops.difference(ia, ib)
        st = ImageStat.Stat(d)
        mean = sum(st.mean) / 3
        bad = sum(1 for px in d.convert('L').getdata() if px > 64) / (ia.size[0] * ia.size[1]) * 100
        print(f'{base} p{page}: mean={mean:.2f} bad%={bad:.2f} mutool={t1*1000:.0f}ms mucraft={t2*1000:.0f}ms')
