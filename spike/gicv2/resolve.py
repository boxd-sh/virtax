# The packages one arm64 package needs, from Ubuntu's ports indexes in
# argv[1], with the files and sha256 the indexes give: argv[2] is the
# package, the rest are left out.
import gzip, re, sys, os
idx = sys.argv[1]
sys.argv = sys.argv[1:]
pk = {}
# later files (updates) override earlier
for f in ['noble_main.gz','noble_universe.gz','noble-updates_main.gz','noble-updates_universe.gz']:
    for block in gzip.open(os.path.join(idx,f),'rt').read().split('\n\n'):
        d = {}
        key=None
        for line in block.split('\n'):
            if line.startswith(' ') and key: d[key]+=line; continue
            if ':' in line:
                key,_,v = line.partition(':'); d[key]=v.strip()
        if 'Package' in d: pk[d['Package']] = d
provides = {}
for n,d in pk.items():
    for p in d.get('Provides','').split(','):
        p=p.strip().split(' ')[0]
        if p: provides.setdefault(p,n)
skip = set(sys.argv[2:])
want=[sys.argv[1]]; got=set()
while want:
    n=want.pop()
    n=n.split(':')[0]
    if n in got or n in skip: continue
    if n not in pk:
        if n in provides: n=provides[n]
        else: print('missing',n,file=sys.stderr); continue
    if n in got: continue
    got.add(n)
    d=pk[n]
    for dep in (d.get('Depends','')+','+d.get('Pre-Depends','')).split(','):
        dep=dep.strip()
        if not dep: continue
        alt=dep.split('|')[0].strip()
        name=re.split(r'[\s(]',alt)[0]
        want.append(name)
for n in sorted(got):
    d=pk[n]; print(d['Filename'], d['SHA256'])
