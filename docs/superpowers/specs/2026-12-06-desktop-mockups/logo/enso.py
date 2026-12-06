#!/usr/bin/env python3
"""Sumi logo generator: the ensō as one simulated brush stroke, plus small pixel versions.

Standard library only. Deterministic: the same parameters and seed always give the same files.

    python3 enso.py OUTDIR

writes into OUTDIR:
    sumi-logo.svg            large logo, dark ink, with the seal (for light backgrounds)
    sumi-logo-light.svg      large logo, light ink, with the seal (for dark backgrounds)
    sumi-logo-N.svg          pixel version, N in SIZES, dark ink (crisp rectangles, transparent background)
    sumi-logo-N-light.svg    pixel version, light ink

How the stroke is made: a spine runs round a circle (with a little wander). Along it the width swells
where the brush lands, then thins. The stroke is drawn as many parallel bristle strands. Past
`dry_start` the brush runs dry: strands skip (outer ones first) and end at uneven points, which gives
the frayed tail. The small versions use the same spine without bristles (a solid silhouette whose tail
tapers away), rasterised with exact area coverage and snapped to four ink levels; the seal is snapped to
whole pixels.
"""
import math, os, random, sys

INK = "#2A2A28"        # theme role `ink`-like dark for the logo on light backgrounds
INK_LIGHT = "#D3D2CD"  # theme `term_fg`, for dark backgrounds
SEAL = "#B8432E"       # theme `seal`
SIZES = (16, 20, 24, 32, 48)
SEAL_PX = {16: 2, 20: 3, 24: 3, 32: 4, 48: 6}

# The approved logo ("B3": heavy, loaded brush that runs dry from the top, frayed tail). Units: a 200×200 box.
LOGO = dict(
    seed=12, cx=96, cy=98, R=66, ovalx=1.0, ovaly=1.0, tilt=0.0,
    start=140.0, sweep=330.0, direction=1,      # lands lower left, clockwise on screen
    W=31.0, entry_min=0.75, peak=0.07, taper=0.45, taper_pow=1.4, wobble=0.06, wander=0.025,
    strands=60, dry_start=0.42, dryness=0.95, tail_spread=0.26, edge_rough=0.25, rough_base=0.12,
    head_blob=1.0,
    seal_x=166, seal_y=168, seal_size=15,
)
# Small sizes: the same stroke as a solid silhouette, slightly more open, the tail tapering away.
SMALL = dict(LOGO, dryness=0.0, tail_spread=0.0, edge_rough=0.0, taper=0.9, taper_pow=1.5, W=36.0, wobble=0.02, sweep=300.0)


def smooth(x):
    x = max(0.0, min(1.0, x))
    return x * x * (3 - 2 * x)


class Noise1D:
    """Smooth value noise on the real line."""
    def __init__(self, seed):
        r = random.Random(seed)
        self.v = [r.random() for _ in range(512)]

    def __call__(self, x):
        i = math.floor(x)
        f = x - i
        a = self.v[i % 512]
        b = self.v[(i + 1) % 512]
        return a + (b - a) * smooth(f)


class Stroke:
    def __init__(self, p, samples=200):
        self.p = p
        self.rnd = random.Random(p['seed'])
        self.nr = Noise1D(self.rnd.random() * 1e6)
        self.nw = Noise1D(self.rnd.random() * 1e6)
        self.ts = [i / samples for i in range(samples + 1)]
        self.pts = [self.spine(t) for t in self.ts]
        self.ws = [self.width(t) for t in self.ts]
        self.normals = []
        for i in range(len(self.pts)):
            a = self.pts[max(0, i - 1)]
            b = self.pts[min(len(self.pts) - 1, i + 1)]
            dx, dy = b[0] - a[0], b[1] - a[1]
            L = math.hypot(dx, dy) or 1.0
            self.normals.append((-dy / L, dx / L))

    def spine(self, t):
        p = self.p
        a = math.radians(p['start'] + p['direction'] * p['sweep'] * t)
        r = p['R'] * (1 + p['wander'] * (self.nr(t * 5) - 0.5) * 2)
        x, y = r * math.cos(a) * p['ovalx'], r * math.sin(a) * p['ovaly']
        ct, st = math.cos(math.radians(p['tilt'])), math.sin(math.radians(p['tilt']))
        return p['cx'] + x * ct - y * st, p['cy'] + x * st + y * ct

    def width(self, t):
        p = self.p
        W = p['W']
        if t < p['peak']:
            w = W * (p['entry_min'] + (1 - p['entry_min']) * smooth(t / p['peak']))
        else:
            s = (t - p['peak']) / (1 - p['peak'])
            w = W * (1 - p['taper'] * s ** p['taper_pow'])
        return w * (1 + p['wobble'] * (self.nw(t * 7) - 0.5) * 2)

    def head(self):
        """The landing blob: a blunt, flattened ellipse where the brush presses down."""
        p = self.p
        x0, y0 = self.pts[0]
        nx, ny = self.normals[0]
        br = self.ws[0] / 2 * p['head_blob']
        tx, ty = ny, -nx
        back = br * 0.25 * (1 if p['direction'] == 1 else -1)
        ang = math.atan2(ny, nx)
        return x0 + tx * back, y0 + ty * back, br * 1.0, br * 0.62, ang

    def bristles(self):
        """Polygons, one per inked run of each bristle."""
        p, rnd = self.p, self.rnd
        N = p['strands']
        polys = []
        for k in range(N):
            u = -0.5 + (k + 0.5) / N + (rnd.random() - 0.5) * 0.5 / N
            edge = abs(u) * 2
            t_end = 1 - p['tail_spread'] * (0.25 + 0.75 * edge ** 1.3) * rnd.random() - p['tail_spread'] * 0.3 * edge
            nz = Noise1D(rnd.random() * 1e6)
            er = Noise1D(rnd.random() * 1e6)
            freq = 18 + rnd.random() * 22
            seg = []

            def flush():
                if len(seg) >= 2:
                    left = [(x + nx * (o + h), y + ny * (o + h)) for (x, y, nx, ny, o, h) in seg]
                    right = [(x + nx * (o - h), y + ny * (o - h)) for (x, y, nx, ny, o, h) in seg]
                    polys.append(left + right[::-1])
                seg.clear()

            for i, t in enumerate(self.ts):
                if t > t_end:
                    break
                dprog = smooth((t - p['dry_start']) / (1 - p['dry_start'])) if t > p['dry_start'] else 0.0
                d_here = min(0.97, p['dryness'] * dprog * (0.55 + 0.6 * edge))
                if nz(t * freq) > d_here:
                    x, y = self.pts[i]
                    nx, ny = self.normals[i]
                    w = self.ws[i]
                    rb = p['rough_base']
                    rough = 1 + p['edge_rough'] * (rb + (1 - rb) * dprog) * (er(t * 40) - 0.5) * 2 * edge ** 3
                    h = w / N * 0.85 * (1.0 if edge < 0.9 else 0.8)
                    seg.append((x, y, nx, ny, u * w * rough, h))
                else:
                    flush()
            flush()
        return polys

    def silhouette(self):
        """One outline polygon around the whole stroke (for the small versions)."""
        left = [(x + nx * w / 2, y + ny * w / 2) for (x, y), (nx, ny), w in zip(self.pts, self.normals, self.ws)]
        right = [(x - nx * w / 2, y - ny * w / 2) for (x, y), (nx, ny), w in zip(self.pts, self.normals, self.ws)]
        return left + right[::-1]


def large_svg(ink, p=LOGO):
    s = Stroke(p)
    hx, hy, rx, ry, ang = s.head()
    d = ''.join('M' + 'L'.join(f'{x:.1f},{y:.1f}' for x, y in poly) + 'Z' for poly in s.bristles())
    z = p['seal_size']
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 200"><title>Sumi</title>'
            f'<g fill="{ink}"><ellipse cx="{hx:.1f}" cy="{hy:.1f}" rx="{rx:.1f}" ry="{ry:.1f}" '
            f'transform="rotate({math.degrees(ang):.0f} {hx:.1f} {hy:.1f})"/><path d="{d}"/></g>'
            f'<rect x="{p["seal_x"]}" y="{p["seal_y"]}" width="{z}" height="{z}" fill="{SEAL}"/></svg>\n')


def spans_polygon(poly, y):
    xs = []
    n = len(poly)
    for i in range(n):
        (x1, y1), (x2, y2) = poly[i], poly[(i + 1) % n]
        if (y1 <= y < y2) or (y2 <= y < y1):
            xs.append(x1 + (y - y1) * (x2 - x1) / (y2 - y1))
    xs.sort()
    return [(xs[i], xs[i + 1]) for i in range(0, len(xs) - 1, 2)]


def spans_ellipse(e, y):
    cx, cy, rx, ry, ang = e
    # solve for x on the rotated ellipse at this y: ((x'cos+y'sin)/rx)^2 + ((-x'sin+y'cos)/ry)^2 = 1, x'=x-cx, y'=y-cy
    c, s = math.cos(ang), math.sin(ang)
    yy = y - cy
    A = (c / rx) ** 2 + (s / ry) ** 2
    B = 2 * yy * (c * s / rx ** 2 - s * c / ry ** 2)
    C = yy ** 2 * ((s / rx) ** 2 + (c / ry) ** 2) - 1
    disc = B * B - 4 * A * C
    if disc <= 0:
        return []
    r = math.sqrt(disc)
    return [(cx + (-B - r) / (2 * A), cx + (-B + r) / (2 * A))]


def union(spans):
    out = []
    for a, b in sorted(spans):
        if out and a <= out[-1][1]:
            out[-1] = (out[-1][0], max(out[-1][1], b))
        else:
            out.append((a, b))
    return out


def coverage(n, p=SMALL, sub=16):
    """Exact horizontal coverage, `sub` scanlines per pixel; returns an n×n grid of 0..1."""
    s = Stroke(p, samples=400)
    poly = s.silhouette()
    head = s.head()
    k = n / 200.0
    poly = [(x * k, y * k) for x, y in poly]
    head = (head[0] * k, head[1] * k, head[2] * k, head[3] * k, head[4])
    g = [[0.0] * n for _ in range(n)]
    for j in range(n):
        for v in range(sub):
            y = j + (v + 0.5) / sub
            for a, b in union(spans_polygon(poly, y) + spans_ellipse(head, y)):
                for i in range(max(0, int(math.floor(a))), min(n, int(math.ceil(b)))):
                    g[j][i] += max(0.0, min(b, i + 1) - max(a, i)) / sub
    return g


def quant(a):
    return 0 if a < 0.16 else 1 if a < 0.5 else 2 if a < 0.84 else 3


def pixel_svg(n, ink):
    g = coverage(n)
    k = SEAL_PX[n]
    rects = []
    for j in range(n):
        i = 0
        while i < n:
            level = 0 if (i >= n - k and j >= n - k) else quant(g[j][i])
            i0 = i
            while i < n and (0 if (i >= n - k and j >= n - k) else quant(g[j][i])) == level:
                i += 1
            if level:
                op = '' if level == 3 else f' fill-opacity="{level / 3:.3f}"'
                rects.append(f'<rect x="{i0}" y="{j}" width="{i - i0}" height="1"{op}/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{n}" height="{n}" viewBox="0 0 {n} {n}" '
            f'shape-rendering="crispEdges"><title>Sumi</title><g fill="{ink}">{"".join(rects)}</g>'
            f'<rect x="{n - k}" y="{n - k}" width="{k}" height="{k}" fill="{SEAL}"/></svg>\n')


def main(out):
    os.makedirs(out, exist_ok=True)
    files = {'sumi-logo.svg': large_svg(INK), 'sumi-logo-light.svg': large_svg(INK_LIGHT)}
    for n in SIZES:
        files[f'sumi-logo-{n}.svg'] = pixel_svg(n, INK)
        files[f'sumi-logo-{n}-light.svg'] = pixel_svg(n, INK_LIGHT)
    for name, text in files.items():
        with open(os.path.join(out, name), 'w') as f:
            f.write(text)
    print('\n'.join(sorted(files)))


if __name__ == '__main__':
    main(sys.argv[1] if len(sys.argv) > 1 else '.')
