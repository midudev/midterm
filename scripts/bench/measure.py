#!/usr/bin/env python3
"""measure.py PID ETIQUETA DIR → fila con el footprint y su desglose (MB), y volcados en DIR.
Columnas: etiqueta, footprint, pool de Metal, bloques de 8 MB, IOSurface, malloc sucio, malloc vivo, resto."""
import re, subprocess, sys
pid, label, out = sys.argv[1:4]
def run(*a):
    return subprocess.run(a, capture_output=True, text=True, errors='replace').stdout
fp = run('footprint', '-f', 'bytes', '--pid', pid)
vs = run('vmmap', '-summary', pid)
vm = run('vmmap', pid)
for ext, text in (('fp', fp), ('vsum', vs), ('vmmap', vm)):
    open(f'{out}/{label}.{ext}', 'w').write(text)
cat = {}
for m in re.finditer(r'^\s*(\d+) B\s+\d+ B\s+\d+ B\s+\d+\s+(.+)$', fp, re.M):
    cat[m[2].strip()] = int(m[1])
total = int(re.search(r'phys_footprint: (\d+) B', fp)[1])
pool = cat.get('Owned physical footprint (unmapped) (graphics)', 0)
ios = cat.get('IOSurface', 0)
mdirty = sum(v for k, v in cat.items() if k.startswith('Malloc') or k.startswith('MALLOC'))
unit = {'K': 1 << 10, 'M': 1 << 20, 'G': 1 << 30}
def size(s):
    return float(s[:-1]) * unit[s[-1]] if s[-1] in unit else float(s)
live = 0
for line in vs.splitlines():
    f = line.split()
    if len(f) >= 9 and re.search(r'_0x[0-9a-f]+$', f[0] if len(f) == 10 else ' '.join(f[:-9])):
        live += size(f[-4])
blocks = len(re.findall(r'^owned unmapped \(graphics\).*\b8192K\b', vm, re.M))
mb = lambda b: f'{b / 1048576:.1f}'
print('\t'.join([label, mb(total), mb(pool), str(blocks), mb(ios), mb(mdirty), mb(live), mb(total - pool - ios - mdirty)]))
