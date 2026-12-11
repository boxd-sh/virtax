"""G7 of the end gate: every line of the fault lists of TREE is seeded (its
perl substitution changes its file) and the tree builds with it in.
Faults are built in groups, one per file at a time, and a group that does
not build is split until the fault is found. A cargo that fails without a
compiler error is no result: it stops the part as UNJUDGED.

    python3 -I seeds.py TREE TARGET
"""
import os, subprocess, sys

tree, target = sys.argv[1:3]
here = os.path.join(tree, "cluster/tests/same-state")
lists = [os.path.join(here, "faults.list")] + sorted(
    os.path.join(here, "faults.d", n) for n in os.listdir(os.path.join(here, "faults.d")) if n.endswith(".list"))
faults = []
for path in lists:
    for line in open(path):
        line = line.rstrip("\n")
        if not line or line.startswith("#"):
            continue
        name, file, what, sub = line.split("|", 3)
        crate = "virtax-cluster"
        if "@" in name and "=" in name.split("@", 1)[1]:
            crate = name.split("@", 1)[1].split("=", 1)[0]
        faults.append(dict(list=os.path.basename(path), name=name.split("@")[0], file=file,
                           what=what, sub=sub[2:] if sub.startswith("0,") else sub, crate=crate))

def run(*args, **kw):
    return subprocess.run(args, capture_output=True, text=True, **kw)

def clean():
    r = run("git", "-C", tree, "checkout", "--quiet", "--", ".")
    assert r.returncode == 0, r.stderr

def seeded(fault):
    """The file with the fault in, or None when the substitution changes nothing."""
    path = os.path.join(tree, fault["file"])
    if not os.path.exists(path):
        return None
    before = open(path, "rb").read()
    r = run("perl", "-0pi", "-e", fault["sub"], path)
    after = open(path, "rb").read()
    open(path, "wb").write(before)
    return after if r.returncode == 0 and after != before else None

class Unjudged(Exception):
    pass

def builds(group):
    clean()
    for fault in group:
        open(os.path.join(tree, fault["file"]), "wb").write(fault["seeded"])
    crates = sorted({f["crate"] for f in group} | {"virtax-cluster"})
    args = ["cargo", "check", "--quiet", "--tests", "--examples", "--target-dir", target]
    for crate in crates:
        args += ["-p", crate]
    r = run(*args, cwd=tree)
    clean()
    if r.returncode == 0:
        return True
    if "error[E" in r.stderr or "could not compile" in r.stderr:
        return False
    raise Unjudged(r.stderr.strip().splitlines()[-3:])

def find(group, out):
    if builds(group):
        return
    if len(group) == 1:
        out.append(group[0])
        return
    half = len(group) // 2
    find(group[:half], out)
    find(group[half:], out)

clean()
r = run("cargo", "--version", cwd=tree)
if r.returncode != 0:
    print("UNJUDGED: cargo does not run in the tree:", r.stderr.strip()[-300:])
    sys.exit(2)
not_seeded = []
for fault in faults:
    fault["seeded"] = seeded(fault)
    if fault["seeded"] is None:
        not_seeded.append(fault)
ready = [f for f in faults if f["seeded"] is not None]
groups = []
for fault in ready:
    for group in groups:
        if all(g["file"] != fault["file"] for g in group):
            group.append(fault)
            break
    else:
        groups.append([fault])
broken = []
try:
    for group in groups:
        find(group, broken)
except Unjudged as error:
    print("UNJUDGED: cargo failed with no compiler error:", *error.args[0], sep="\n  ")
    sys.exit(2)
for f in not_seeded:
    print(f"NOT SEEDED: {f['list']}: {f['name']} ({f['file']}): {f['what']}")
for f in broken:
    print(f"DID NOT BUILD: {f['list']}: {f['name']} ({f['file']}): {f['what']}")
print(f"{len(faults)} faults in {len(lists)} lists: {len(not_seeded)} NOT SEEDED, "
      f"{len(broken)} DID NOT BUILD, built in {len(groups)} groups")
sys.exit(1 if not_seeded or broken else 0)
