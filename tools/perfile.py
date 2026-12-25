#!/usr/bin/env python3
"""On which files MuCraft takes more processor time or memory than mutool.

usage: tools/perfile.py TASK LIST [EVERY]

  TASK   draw   pages 1 to 3 at 150 dpi as PPM
         png    the same as PNG
         text   the text of all pages
         open   only `info`
  LIST   a file with the path of a PDF file on each line; EVERY takes every so many of them

Both programs get one thread, and each file one core of $CORES (16-19, or the first four there are),
both programs on the same one, one after the other. Where MuCraft takes 90 % of mutool's time or
more, the two are timed again (the best of five for short ones). Slower means 5 % and 2 ms more,
more memory 10 % and 5 MB more. Each file's numbers go to out/perfile-TASK.tsv: mutool's and
MuCraft's time in ms, memory in MB, bytes made and exit codes. $MUTOOL and $MUCRAFT name the programs.
"""
import concurrent.futures as cf, os, queue, shutil, subprocess, sys, tempfile, threading, time

M = os.environ.get('MUTOOL', 'reference/mupdf/build/release/mutool')
C = os.environ.get('MUCRAFT', 'target/release/mucraft')


def cores():
    if 'CORES' in os.environ:
        a, _, b = os.environ['CORES'].partition('-')
        return list(range(int(a), int(b or a) + 1))
    return sorted(os.sched_getaffinity(0))[:4]


def main():
    if len(sys.argv) < 3 or sys.argv[1] not in ('draw', 'png', 'text', 'open'):
        sys.exit(__doc__)
    task, src = sys.argv[1:3]
    every = int(sys.argv[3]) if len(sys.argv) > 3 else 1
    files = [l.rstrip('\n') for l in open(src) if l.strip()][::every]
    out = tempfile.mkdtemp(prefix='perfile', dir='/dev/shm')
    free = queue.Queue()
    for c in cores():
        free.put(c)

    def run(program, f, core):
        """Processor time in s, memory in MB, exit code, bytes made."""
        d = f'{out}/{core}'
        os.makedirs(d, exist_ok=True)
        one = ['-T', '1'] if program == C else ['-q']
        args = {
            'draw': ['draw', '-r', '150', '-F', 'ppm', '-o', f'{d}/%d.ppm', *one, f, '1-3'],
            'png': ['draw', '-r', '150', '-F', 'png', '-o', f'{d}/%d.png', *one, f, '1-3'],
            'text': ['draw', '-F', 'txt', '-o', f'{d}/t.txt', *one, f],
            'open': ['info', f],
        }[task]
        p = subprocess.Popen(['taskset', '-c', str(core), program, *args], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        timer = threading.Timer(60, p.kill)
        timer.start()
        _, status, use = os.wait4(p.pid, 0)
        timer.cancel()
        p.returncode = 0
        made = sum(e.stat().st_size for e in os.scandir(d))
        for e in os.scandir(d):
            os.remove(e)
        return use.ru_utime + use.ru_stime, use.ru_maxrss / 1024, os.waitstatus_to_exitcode(status), made

    def both(f):
        core = free.get()
        try:
            m, c = run(M, f, core), run(C, f, core)
            if c[0] > .9 * m[0] and max(c[0], m[0]) < 1.5:
                ms, cs = [m], [c]
                for _ in range(4 if max(c[0], m[0]) < .3 else 1):
                    ms.append(run(M, f, core))
                    cs.append(run(C, f, core))
                m, c = min(ms), min(cs)
            return f, m, c
        finally:
            free.put(core)

    start = time.time()
    with cf.ThreadPoolExecutor(free.qsize()) as pool:
        got = list(pool.map(both, files))
    shutil.rmtree(out)
    ok = [g for g in got if g[1][3] > 0 and g[2][3] > 0 or task == 'open']
    print(f'{task}: {len(files)} files in {time.time() - start:.0f} s, both make something: {len(ok)}; '
          f'processor: mutool {sum(g[1][0] for g in ok):.1f} s, mucraft {sum(g[2][0] for g in ok):.1f} s; '
          f'memory: mutool {sum(g[1][1] for g in ok) / 1024:.1f} GB, mucraft {sum(g[2][1] for g in ok) / 1024:.1f} GB in all')
    slower = sorted((g for g in ok if g[2][0] > 1.05 * g[1][0] and g[2][0] - g[1][0] > .002), key=lambda g: g[1][0] - g[2][0])
    print(f'slower on {len(slower)} files, by {sum(g[2][0] - g[1][0] for g in slower):.2f} s in all')
    os.makedirs('out', exist_ok=True)
    with open(f'out/perfile-{task}.tsv', 'w') as w:
        for f, m, c in got:
            w.write(f'{f}\t{m[0] * 1000:.1f}\t{c[0] * 1000:.1f}\t{m[1]:.0f}\t{c[1]:.0f}\t{m[3]}\t{c[3]}\t{m[2]}\t{c[2]}\n')
    for f, m, c in slower[:45]:
        print(f'{m[0] * 1000:8.1f} {c[0] * 1000:8.1f} ms  {m[1]:5.0f} {c[1]:5.0f} MB  {f}')
    fat = sorted((g for g in ok if g[2][1] > 1.1 * g[1][1] and g[2][1] - g[1][1] > 5), key=lambda g: g[1][1] - g[2][1])
    print(f'more memory on {len(fat)} files')
    for f, m, c in fat[:25]:
        print(f'{m[1]:5.0f} {c[1]:5.0f} MB  {m[0] * 1000:8.1f} {c[0] * 1000:8.1f} ms  {f}')


if __name__ == '__main__':
    main()
