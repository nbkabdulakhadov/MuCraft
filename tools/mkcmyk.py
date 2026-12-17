#!/usr/bin/env python3
"""Makes crates/mucraft/src/render/cmyk.bin: what CMYK colours look like, for files that do not say.

usage: tools/mkcmyk.py TR001CLR.AVG      (needs numpy)

The measurements are those of ANSI/CGATS TR 001-1995, "Color Characterization Data for Type 1
Printing" (SWOP), from https://printtechnologies.org/standards/characterization-data-sets: 928
patches printed with known inks. Between them a smooth function is laid through the cube roots of
their XYZ values relative to the paper. The darkest print becomes black and the paper white, as
viewers do it, and D50 becomes the white of sRGB.

The file has GRID steps of each ink, black changing fastest, then yellow, magenta and cyan; for each
node R, G and B of sRGB with its curve, 1/4096 each, as 16-bit numbers, low byte first. Colours that
a screen cannot show are below 0 or above 1.
"""
import sys
import numpy as np

GRID, BLACK = 9, 0.0225


def patches(path):
    inside, out = False, []
    for line in open(path, encoding='latin-1'):
        if line.startswith(('BEGIN_DATA', 'END_DATA')):
            inside = line.strip() == 'BEGIN_DATA'
            continue
        f = line.split('#')[0].split()
        if not inside or len(f) < 9:
            continue
        out.append(([0] * 4 if f[2] == 'Paper' else [float(x) / 100 for x in f[2:6]]) + [float(x) / 100 for x in f[-3:]])
    out = np.array(out)
    return out[:, :4], out[:, 4:]


class Press:
    def __init__(self, inks, xyz):
        paper = xyz[(inks == 0).all(1)].mean(0)
        self.at, which = np.unique(inks, axis=0, return_inverse=True)
        which = which.ravel()
        v = np.array([np.cbrt(xyz[which == i] / paper).mean(0) for i in range(len(self.at))])
        self.x = self.bent(self.at)
        p = self.poly(self.x)
        n, m = p.shape
        a = np.block([[self.far(self.x) + 1e-4 * np.eye(n), p], [p.T, np.zeros((m, m))]])
        self.w = np.linalg.solve(a, np.vstack([v, np.zeros((m, 3))]))

    @staticmethod
    def bent(c):
        return c ** 0.8

    def far(self, x):
        return np.sqrt(((x[:, None] - self.x[None]) ** 2).sum(-1)) ** 3

    @staticmethod
    def poly(x):
        return np.hstack([np.ones((len(x), 1)), x] + [(x[:, i] * x[:, j])[:, None] for i in range(4) for j in range(i, 4)])

    def __call__(self, inks):
        """XYZ relative to the paper."""
        x = self.bent(np.asarray(inks, float))
        n = len(self.x)
        return np.clip(self.far(x) @ self.w[:n] + self.poly(x) @ self.w[n:], 0, None) ** 3


def srgb(xyz):
    """With its curve, which goes on below 0 as above."""
    to = np.array([[3.1338561, -1.6168667, -.4906146], [-.9787684, 1.9161415, .0334540], [.0719453, -.2289914, 1.4052427]])
    v = (xyz - BLACK) / (1 - BLACK) * [.9642, 1, .8249] @ to.T
    a = abs(v)
    return np.sign(v) * np.where(a <= .0031308, 12.92 * a, 1.055 * a ** (1 / 2.4) - .055)


if __name__ == '__main__':
    press = Press(*patches(sys.argv[1]))
    steps = np.linspace(0, 1, GRID)
    nodes = np.stack(np.meshgrid(steps, steps, steps, steps, indexing='ij'), -1).reshape(-1, 4)
    v = np.clip(srgb(press(nodes)), -0.5, 1.5)
    v[0] = 1  # the paper, exactly
    np.round(v * 4096).astype('<i2').tofile('crates/mucraft/src/render/cmyk.bin')
    print(len(nodes), 'nodes; black ink alone is', (srgb(press([[0, 0, 0, 1]])) * 255).round(1))
