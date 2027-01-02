#!/usr/bin/env python3
"""stats.py A.txt B.txt → median of each numeric column and two-tailed Mann-Whitney p-value between A and B.
Each line: `<throughput> fps=… espera=…% espera_max=…ms sin_drawable=…` (written by tp.sh)."""
import math, re, statistics, sys
def load(p):
    rows = []
    for line in open(p):
        rows.append([float(x) for x in re.findall(r'(?:^|=)(-?\d+(?:\.\d+)?)', line)])
    return rows
def mwu(a, b):
    """Mann-Whitney U test with normal approximation, tie correction, and continuity correction."""
    allv = sorted([(v, 0) for v in a] + [(v, 1) for v in b])
    ranks, i, ties = [0.0] * len(allv), 0, 0.0
    while i < len(allv):
        j = i
        while j < len(allv) and allv[j][0] == allv[i][0]:
            j += 1
        for k in range(i, j):
            ranks[k] = (i + j + 1) / 2
        ties += (j - i) ** 3 - (j - i); i = j
    n1, n2 = len(a), len(b); n = n1 + n2
    u1 = sum(r for r, (_, g) in zip(ranks, allv) if g == 0) - n1 * (n1 + 1) / 2
    sd = math.sqrt(n1 * n2 / 12 * (n + 1 - ties / (n * (n - 1))))
    if sd == 0:
        return 1.0
    z = (abs(u1 - n1 * n2 / 2) - 0.5) / sd
    return math.erfc(max(z, 0) / math.sqrt(2))
A, B = load(sys.argv[1]), load(sys.argv[2])
names = ['caudal MB/s', 'fps', 'espera %', 'espera máx ms', 'sin drawable']
print(f'n = {len(A)} y {len(B)}')
for i, name in enumerate(names):
    a, b = [r[i] for r in A if len(r) > i], [r[i] for r in B if len(r) > i]
    if a and b:
        ma, mb = statistics.median(a), statistics.median(b)
        d = f'{(mb - ma) / ma * 100:+.1f} %' if ma else '-'
        print(f'{name:14s} A {ma:8.2f} [{min(a):.2f}–{max(a):.2f}]   B {mb:8.2f} [{min(b):.2f}–{max(b):.2f}]   {d}   p = {mwu(a, b):.3f}')
