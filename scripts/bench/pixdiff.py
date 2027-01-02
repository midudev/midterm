#!/usr/bin/env python3
"""pixdiff.py A.ppm B.ppm → differing pixels, maximum difference, and bounding box."""
import sys
def load(p):
    d = open(p, 'rb').read()
    parts = d.split(b'\n', 3)
    w, h = map(int, parts[1].split())
    return w, h, parts[3]
wa, ha, a = load(sys.argv[1]); wb, hb, b = load(sys.argv[2])
if (wa, ha) != (wb, hb):
    sys.exit(f'tamaños distintos: {wa}x{ha} y {wb}x{hb}')
if a == b:
    print(f'{wa}x{ha}: idénticos'); sys.exit(0)
n = mx = 0; box = [wa, ha, 0, 0]; hist = {}
for y in range(ha):
    ra, rb = a[y * wa * 3:(y + 1) * wa * 3], b[y * wa * 3:(y + 1) * wa * 3]
    if ra == rb:
        continue
    for x in range(wa):
        pa, pb = ra[x * 3:x * 3 + 3], rb[x * 3:x * 3 + 3]
        if pa != pb:
            d = max(abs(pa[i] - pb[i]) for i in range(3)); n += 1; mx = max(mx, d); hist[d] = hist.get(d, 0) + 1
            box = [min(box[0], x), min(box[1], y), max(box[2], x), max(box[3], y)]
            if n <= 5:
                print(f'  ({x},{y}): {tuple(pa)} / {tuple(pb)}')
print(f'{wa}x{ha}: {n} píxeles distintos ({n / wa / ha * 100:.4f} %), diferencia máxima {mx}, zona {box}, por diferencia {dict(sorted(hist.items())[:8])}')
