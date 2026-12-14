#!/usr/bin/env bash
# The end gate of stage 1 of virtax: run before stage-1 becomes main.
#
#   cluster/tests/end-gate/end-gate.sh [--parts G1,G3,...] HEAD_SHA
#
# --parts runs only the parts named (all seven when not given), so that the
# gate can be split over two machines; the last lines then say which parts
# did NOT run here, and a part not run is never "ok".
#
# Makes a fresh clone under /var/tmp/end-gate, and judges HEAD_SHA against
# BASE0 (the last commit of main before any kind was held as a table) and
# MAIN (main when stage-1 was cut). Every part runs whatever came before;
# logs land in /var/tmp/end-gate/logs/ (END_GATE_ROOT moves them). BASE0 is
# fitted to the gated tree's harness by its own cluster/tests/same-state/fit
# (through make for G1, directly for G3); a fixture of BASE0 that differs
# from HEAD's must be listed in that tree's same-state/expected-differences
# as "fixture: SEED-FILE STEP | pull request | test". Beside this script:
# seeds.py (G7: every fault list's line seeds and builds).
# Exit 0 only when every part is ok.
set -u

all_parts="G1 G2 G3 G4 G5 G6 G7"
parts=$all_parts
if [ "${1:-}" = --parts ]; then
    parts=$(tr ',' ' ' <<<"${2:?usage: cluster/tests/end-gate/end-gate.sh [--parts G1,G3,...] HEAD_SHA}")
    shift 2
elif [[ "${1:-}" == --parts=* ]]; then
    parts=$(tr ',' ' ' <<<"${1#--parts=}")
    shift
fi
for part in $parts; do
    case " $all_parts " in
    *" $part "*) ;;
    *) echo "no part $part: the parts are $all_parts" >&2; exit 2 ;;
    esac
done
wanted() { case " $parts " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
head_sha=${1:?usage: cluster/tests/end-gate/end-gate.sh [--parts G1,G3,...] HEAD_SHA}
here=$(cd "$(dirname "$0")" && pwd)
BASE0=c99c70bf0442c1cf5e682604877ccc16d881ffe9
BASE0_RULES=4
MAIN=41ccc803ca4bcab962c3ae1569b60b84be50fc62
root=${END_GATE_ROOT:-/var/tmp/end-gate}
logs=$root/logs
clone=$root/clone
T=3000

# shellcheck disable=SC1090
source "$HOME/.cargo/env"
export CARGO_INCREMENTAL=0

start=$(date +%s)
if [ -d "$root" ]; then
    git -C "$clone" worktree prune 2>/dev/null
    rm -rf "${root:?}"
fi
mkdir -p "$logs"
declare -A result

say() { echo "[$(date +%H:%M:%S)] $*" | tee -a "$logs/gate.log"; }
fail() { # part, what
    result[$1]="${result[$1]:+${result[$1]}; }$2"
    say "$1: $2"
}

reference=()
[ -d /home/boxd/virtax/.git ] && reference=(--reference /home/boxd/virtax)
say "clone"
if ! git clone -q "${reference[@]}" https://github.com/boxd-sh/virtax "$clone" >"$logs/clone.log" 2>&1 \
    || ! git -C "$clone" fetch -q origin stage-1 main >>"$logs/clone.log" 2>&1 \
    || ! git -C "$clone" checkout -q --detach "$head_sha" >>"$logs/clone.log" 2>&1; then
    echo "clone of $head_sha failed: see $logs/clone.log"
    for part in G1 G2 G3 G4 G5 G6 G7; do echo "$part FAILED: no clone"; done
    exit 1
fi
head_sha=$(git -C "$clone" rev-parse HEAD)
say "HEAD $head_sha"
say "parts run here: $parts"

# The toolchain the tree names is installed once, here, before any cargo
# runs beside another: rustup installing it under several cargo commands at
# once fails, and a failure of the toolchain must never read as a result.
if ! (cd "$clone" && cargo --version && cargo clippy --version && rustup show active-toolchain) >"$logs/toolchain.log" 2>&1; then
    echo "the toolchain does not run in the clone: see $logs/toolchain.log"
    for part in G1 G2 G3 G4 G5 G6 G7; do echo "$part FAILED: no toolchain"; done
    exit 1
fi

# ---------------------------------------------------------------- G2 starts
if wanted G2; then
# Three order runs in their own worktrees and target directories, in the
# background, while G1 runs (the machine has 8 processors).
say "G2: order runs at BASE0, MAIN, HEAD (background)"
declare -A order_pid
for pair in "base0:$BASE0" "main:$MAIN" "head:$head_sha"; do
    name=${pair%%:*}
    sha=${pair#*:}
    git -C "$clone" worktree add -q --detach "$root/wt-$name" "$sha" >>"$logs/g2.log" 2>&1
    (
        cd "$root/wt-$name" &&
            timeout 5400 cargo run --release -q -p virtax-cluster --example order \
                --target-dir "$root/target-order-$name" >"$logs/order-$name.out" 2>"$logs/order-$name.err"
        echo "exit $?" >>"$logs/order-$name.err"
    ) &
    order_pid[$name]=$!
done
fi

# ---------------------------------------------------------------------- G1
if wanted G1; then
say "G1: make BASE0"
(
    cd "$clone" &&
        SAME_STATE_TARGET="$root/target-base0" timeout $T cluster/tests/same-state/make "$BASE0"
) >"$logs/g1-make.log" 2>&1 || fail G1 "make $BASE0 failed (see g1-make.log)"
# BASE0 applies rules 1 to 4: what it writes at higher rules, or raised to
# them, says nothing of it, so the tree's own fixtures there are put back, as
# they were written.
for fixture in "$clone"/cluster/tests/same-state/seed-*.rules-* "$clone"/cluster/tests/same-state/seed-*.raise-*; do
    [ -e "$fixture" ] || continue
    name=$(basename "$fixture")
    case $name in
        *.raise-*) rules=${name##*.raise-} ;;
        *) rules=${name##*.rules-} ;;
    esac
    rules=${rules%.last}
    if [ "$rules" -gt "$BASE0_RULES" ]; then
        git -C "$clone" checkout -q "$head_sha" -- "cluster/tests/same-state/$name" 2>/dev/null || rm -f "$fixture"
    fi
done
echo "G1: fixtures past rules $BASE0_RULES are the tree's own, written by $(git -C "$clone" show "$head_sha:cluster/tests/same-state/written-by")" | tee -a "$logs/gate.log"
git -C "$clone" status --short -- cluster/tests/same-state >"$logs/g1-status.txt"
git -C "$clone" diff --stat -- cluster/tests/same-state >>"$logs/g1-status.txt"
# Every fixture BASE0 wrote that differs from HEAD's, with its first
# differing step, must be listed in expected-differences as a fixture line;
# and every listed one must differ there.
python3 -I - "$clone" "$head_sha" "$clone/cluster/tests/same-state/expected-differences" >"$logs/g1-differences.txt" 2>&1 <<'PY' || fail G1 "fixtures of BASE0 differ (see g1-differences.txt)"
import subprocess, sys, os
clone, head, expected_file = sys.argv[1:4]
d = os.path.join(clone, "cluster/tests/same-state")
expected = set()
if os.path.exists(expected_file):
    for line in open(expected_file):
        if line.startswith("fixture:"):
            parts = line[len("fixture:"):].split("|")[0].split()
            expected.add((parts[0], int(parts[1])))
names = subprocess.run(["git", "-C", clone, "ls-tree", "--name-only", head, "cluster/tests/same-state/"],
                       capture_output=True, text=True, check=True).stdout.split()
names = sorted(set(os.path.basename(n) for n in names if os.path.basename(n).startswith("seed-"))
               | set(n for n in os.listdir(d) if n.startswith("seed-")))
found = set()
for name in names:
    then = subprocess.run(["git", "-C", clone, "show", f"{head}:cluster/tests/same-state/{name}"],
                          capture_output=True).stdout
    path = os.path.join(d, name)
    now = open(path, "rb").read() if os.path.exists(path) else b""
    if now == then:
        continue
    if name.endswith(".last"):
        step = -1
    else:
        step = next((i // 4 for i in range(0, min(len(now), len(then)), 4) if now[i:i+4] != then[i:i+4]),
                    min(len(now), len(then)) // 4)
    found.add((name, step))
    print(f"differs: {name} first at step {step}")
bad = sorted(found - expected) + [("listed but the same:", e) for e in sorted(expected - found)]
for b in bad:
    print("NOT EXPECTED:", *b)
print(f"{len(found)} differ, {len(found & expected)} expected")
sys.exit(1 if bad else 0)
PY
say "G1: same_state at HEAD with BASE0's fixtures"
(cd "$clone" && timeout $T cargo test -p virtax-cluster --test same_state --target-dir "$root/target-head") \
    >"$logs/g1-same-state.log" 2>&1 || fail G1 "same_state fails at HEAD (see g1-same-state.log)"
grep -E '^test result' "$logs/g1-same-state.log" | tee -a "$logs/gate.log"
fi

# ---------------------------------------------------------------------- G3
if wanted G3; then
say "G3: bytes both ways"
b0=$root/wt-g3-base0
g3=$root/g3
mkdir -p "$g3"
(cd "$clone" && cluster/tests/same-state/fit "$BASE0" "$b0") >"$logs/g3-setup.log" 2>&1 ||
    fail G3 "BASE0 is not fitted with the harness and the bytes example (see g3-setup.log)"
(cd "$b0" && timeout $T cargo build -q -p virtax-cluster --example bytes --target-dir "$root/target-base0") \
    >"$logs/g3-build-base0.log" 2>&1 || fail G3 "bytes does not build at BASE0"
(cd "$clone" && timeout $T cargo build -q -p virtax-cluster --example bytes --target-dir "$root/target-head") \
    >"$logs/g3-build-head.log" 2>&1 || fail G3 "bytes does not build at HEAD"
B=$root/target-base0/debug/examples/bytes
H=$root/target-head/debug/examples/bytes
same() { # part-label, a, b
    if cmp -s "$2" "$3"; then
        echo "same: $1" >>"$logs/g3.txt"
    else
        echo "DIFFERS: $1 ($(cmp "$2" "$3" 2>&1 | head -1))" >>"$logs/g3.txt"
        fail G3 "$1 differs"
    fi
}
info() { # label, a, b: a raw compare that map order makes meaningless
    if cmp -s "$2" "$3"; then echo "same (raw): $1" >>"$logs/g3.txt"; else echo "differs (raw, map order): $1" >>"$logs/g3.txt"; fi
}
if [ -x "$B" ] && [ -x "$H" ]; then
    (
        cd "$g3" || exit 1
        # rich1: every map at most one entry, so raw bytes are comparable;
        # rich2: two of everything, compared in the canonical form.
        for maps in 1 2; do
            timeout 600 "$B" rich 4 4 "$maps" "rich$maps" || exit 1
            timeout 600 "$H" again "rich$maps" "r$maps.h" || exit 1      # (a) HEAD writes
            timeout 600 "$B" again "r$maps.h" "r$maps.hb" || exit 1      #     BASE0 reads, writes
            timeout 600 "$B" again "rich$maps" "r$maps.b" || exit 1      # (b) BASE0 writes
            timeout 600 "$H" again "r$maps.b" "r$maps.bh" || exit 1      #     HEAD reads, writes
            timeout 600 "$B" run "rich$maps" 3 200 "r$maps.run.b" "r$maps.lines.b" || exit 1   # (c)
            timeout 600 "$H" run "rich$maps" 3 200 "r$maps.run.h" "r$maps.lines.h" || exit 1
            for f in "r$maps.h" "r$maps.hb" "r$maps.b" "r$maps.bh" "r$maps.run.b" "r$maps.run.h"; do
                timeout 600 "$H" canon "$f" "$f.canon" || exit 1
            done
            # BASE0 writes the rich state, so it holds BASE0's kinds; the
            # kinds HEAD added since are listed apart, not compared.
            "$B" rows "rich$maps" >"rich$maps.rows"
            "$H" rows "rich$maps" >"rich$maps.head-rows"
        done
    ) >"$logs/g3-run.log" 2>&1 || fail G3 "the example failed (see g3-run.log)"
    : >"$logs/g3.txt"
    same "(a) rich1 HEAD->BASE0 raw" "$g3/r1.h" "$g3/r1.hb"
    same "(b) rich1 BASE0->HEAD raw" "$g3/r1.b" "$g3/r1.bh"
    same "rich1 BASE0 and HEAD write the same raw" "$g3/r1.b" "$g3/r1.h"
    info "(c) rich1 after 200 changes" "$g3/r1.run.b" "$g3/r1.run.h"
    for m in 1 2; do
        same "(a) rich$m HEAD->BASE0 canonical" "$g3/r$m.h.canon" "$g3/r$m.hb.canon"
        same "(b) rich$m BASE0->HEAD canonical" "$g3/r$m.b.canon" "$g3/r$m.bh.canon"
        same "rich$m BASE0 and HEAD canonical" "$g3/r$m.b.canon" "$g3/r$m.h.canon"
        same "(c) rich$m after 200 changes canonical" "$g3/r$m.run.b.canon" "$g3/r$m.run.h.canon"
        same "(c) rich$m outcome lines" "$g3/r$m.lines.b" "$g3/r$m.lines.h"
    done
    info "(a) rich2 HEAD->BASE0" "$g3/r2.h" "$g3/r2.hb"
    info "(b) rich2 BASE0->HEAD" "$g3/r2.b" "$g3/r2.bh"
    awk '$2=="0"||$2=="1"||$2=="-"{print "rich2 has fewer than two of: "$0}' "$g3/rich2.rows" >>"$logs/g3.txt"
    grep -q 'fewer than two' "$logs/g3.txt" && fail G3 "the rich state lacks a kind"
    echo "kinds HEAD added since BASE0 (not in a state BASE0 writes): $(awk 'NR==FNR{known[$1]=1; next} !($1 in known){printf "%s ", $1}' "$g3/rich2.rows" "$g3/rich2.head-rows")" >>"$logs/g3.txt"
    cat "$logs/g3.txt" >>"$logs/gate.log"
fi
fi

# ---------------------------------------------------------------------- G4
if wanted G4; then
say "G4: merges"
{
    echo "first-parent merges $MAIN..$head_sha:"
    git -C "$clone" log --merges --first-parent --format='  %h %s' "$MAIN..$head_sha"
    echo
    echo "commit | what | remerge-diff empty? | files"
    for m in $(git -C "$clone" rev-list --merges "$MAIN..$head_sha"); do
        n=$(git -C "$clone" show --remerge-diff --format= "$m" | wc -l)
        files=$(git -C "$clone" show --remerge-diff --format= --name-only "$m" | tr '\n' ' ')
        if [ "$n" -eq 0 ]; then empty=yes; else empty=NO; fi
        echo "$(git -C "$clone" rev-parse --short=8 "$m") | $(git -C "$clone" log -1 --format=%s "$m") | $empty | $files"
    done
} >"$logs/g4.txt" 2>&1 || fail G4 "the merges could not be read"
cat "$logs/g4.txt" >>"$logs/gate.log"
nonempty=$(grep -c '| NO |' "$logs/g4.txt")
say "G4: $nonempty merge(s) with a non-empty remerge-diff, for the lead to read: $logs/g4.txt"
fi

# ---------------------------------------------------------------------- G5
if wanted G5; then
say "G5: workspace build, warnings denied"
[ -d "$root/wt-head" ] || git -C "$clone" worktree add -q --detach "$root/wt-head" "$head_sha" >"$logs/g5-setup.log" 2>&1
# worker/images/build.rs builds Go with GOPROXY=off: the modules must be
# in the module cache first, which ./setup does with this one line (a
# machine from the snapshot has not run it).
(cd "$root/wt-head/worker/images" && GOTOOLCHAIN=local GOPRIVATE='github.com/boxd-sh/*' timeout 600 go mod download) \
    >"$logs/g5-go-modules.log" 2>&1 || fail G5 "the Go modules of worker/images do not download (see g5-go-modules.log)"
# The plain build at HEAD itself, not the clone with the gate's patches.
(cd "$root/wt-head" && CARGO_BUILD_WARNINGS=deny timeout $T cargo build --workspace --target-dir "$root/target-build") \
    >"$logs/g5-build.log" 2>&1 || fail G5 "cargo build --workspace fails (see g5-build.log)"
tail -1 "$logs/g5-build.log" | tee -a "$logs/gate.log"
count=$(cd "$root/wt-head" && timeout 600 cargo tree -e features,normal,build -i virtax-cluster 2>"$logs/g5-tree.err" | grep -c from-rest)
echo "from-rest in the normal tree: $count" | tee -a "$logs/gate.log"
[ "$count" = 0 ] || fail G5 "from-rest reaches a normal build ($count)"
fi

# ---------------------------------------------------------------------- G6
if wanted G6; then
# The head takes in the keeps the released build's node wrote (fixtures of
# cluster/tests/takes-in, the takes_in test and tool, in the tree since
# #1103 went in).
say "G6: the head takes in what the released build keeps"
g6=$root/wt-g6
git -C "$clone" worktree add -q --detach "$g6" "$head_sha" >"$logs/g6-setup.log" 2>&1
# From 0.1.10 a build knows rules 5 on only and reads no keep a build before
# them wrote: the takes_in test and tool went with that, and G6 has nothing
# to take in.
g6from=$(sed -n 's/.*pub const APPLIES: proto::Applies = proto::Applies { from: \([0-9]*\),.*/\1/p' "$g6/cluster/src/lib.rs")
if [ "${g6from:-1}" -ge 5 ]; then
    echo "G6: the head's build knows rules $g6from on only: no keep below them to take in" | tee -a "$logs/gate.log"
else
[ -f "$g6/cluster/tests/takes_in.rs" ] && [ -f "$g6/cluster/examples/takes_in.rs" ] ||
    fail G6 "the head has no takes_in test or tool (#1103 is not in it)"
(cd "$g6" && timeout $T cargo test -p virtax-cluster --test takes_in --target-dir "$root/target-head" -- --include-ignored) \
    >"$logs/g6-takes-in.log" 2>&1 || fail G6 "the takes_in test fails (see g6-takes-in.log)"
grep -E '^test result' "$logs/g6-takes-in.log" | tee -a "$logs/gate.log"
# The tool itself, as the lead runs it on a host, on the keep of a worker
# the released build wrote (a learner, from the leader's snapshot): exit 0
# and the PASSED line; and on that keep without its log: exit 1 and the
# FAILED line. Its exit code and last line, not words on the way.
g6tool() { # name, damage, exit wanted, last line wanted (a prefix)
    local at=$root/g6-$1
    rm -rf "$at" && mkdir -p "$at" &&
        tar -C "$at" -xzf "$g6/cluster/tests/takes-in/keep-worker.tar.gz" &&
        eval "$2" &&
        timeout 600 "$root/target-head/debug/examples/takes_in" --end "$at/end.state" "$at/keep" "$at/scratch" \
            >"$logs/g6-$1.log" 2>&1
    local code=$?
    local last
    last=$(tail -1 "$logs/g6-$1.log")
    echo "G6 $1: exit $code: ${last:0:150}" | tee -a "$logs/gate.log"
    [ "$code" = "$3" ] && [[ "$last" == "$4"* ]] ||
        fail G6 "the tool on the worker's keep ($1) did not exit $3 with: $4 (see g6-$1.log)"
}
if (cd "$g6" && timeout $T cargo build -q -p virtax-cluster --example takes_in --target-dir "$root/target-head") \
    >"$logs/g6-build.log" 2>&1; then
    g6tool worker : 0 "takes_in: PASSED: "
    g6tool worker-no-log 'rm -r "$at/keep/log"' 1 "takes_in: FAILED: the keep has no log/"
else
    fail G6 "the takes_in example does not build (see g6-build.log)"
fi
fi
fi

# ---------------------------------------------------------------------- G7
if wanted G7; then
# Every line of the fault lists seeds into the gated tree (its file changes)
# and the tree builds with it in. The fault runs stay with their authors.
say "G7: every fault list's line seeds and builds"
git -C "$clone" worktree add -q --detach "$root/wt-seeds" "$head_sha" >"$logs/g7-setup.log" 2>&1
timeout $T python3 -I "$here/seeds.py" "$root/wt-seeds" "$root/target-seeds" >"$logs/g7-seeds.txt" 2>&1
case $? in
0) ;;
1) fail G7 "fault lines that do not seed or do not build (see g7-seeds.txt)" ;;
*) fail G7 "UNJUDGED: the seeds could not be built (see g7-seeds.txt)" ;;
esac
tail -1 "$logs/g7-seeds.txt" | tee -a "$logs/gate.log"
grep -E '^(NOT SEEDED|DID NOT BUILD|UNJUDGED)' "$logs/g7-seeds.txt" | tee -a "$logs/gate.log"
fi

# ------------------------------------------------------------- G2 finishes
if wanted G2; then
say "G2: waiting for the order runs"
for name in base0 main head; do
    wait "${order_pid[$name]}"
    grep -q '^exit 0$' "$logs/order-$name.err" || fail G2 "the order run at $name failed (see order-$name.err)"
done
# Each tree runs the order example with its own generator and its own form
# of output: how many changes came out otherwise, the seeds and the first
# such change move with the generator, and a tree may print a "tried"
# column or not. So the gate judges, by the header's column names, which
# kinds of change have an OUTCOME decided by the order of which list: that
# set must be the same at HEAD as at BASE0 and at MAIN. The rows where only
# the state came out otherwise are counted for the lead, and the raw diffs
# are kept.
decided() { # the order example's output: "kind | list" with an outcome decided by order
    awk -F' [|] ' 'NR==1 { for (i = 1; i <= NF; i++) if ($i == "outcome otherwise") o = i; next }
        o && $o + 0 > 0 { print $1 " | " $2 }' "$1" | sort -u
}
state_only() {
    awk -F' [|] ' 'NR==1 { for (i = 1; i <= NF; i++) { if ($i == "outcome otherwise") o = i; if ($i == "state otherwise") t = i }; next }
        o && t && $o + 0 == 0 && $t + 0 > 0' "$1" | wc -l
}
diff "$logs/order-base0.out" "$logs/order-head.out" >"$logs/g2-base0-head.raw.diff"
diff "$logs/order-main.out" "$logs/order-head.out" >"$logs/g2-main-head.raw.diff"
# A pair HEAD shows that its tree's same-state/expected-differences lists
# as an "order:" line is known, with its reason: it is taken out of HEAD's
# set before the compare, and a listed pair HEAD does not show is a fault
# of the list, as G1's fixtures are.
listed_orders() {
    sed -n 's/^order: *//p' "$clone/cluster/tests/same-state/expected-differences" |
        awk -F' *[|] *' '{ print $1 " | " $2 }' | sort -u
}
decided_head() { comm -23 <(decided "$logs/order-head.out") <(listed_orders); }
comm -13 <(decided "$logs/order-head.out") <(listed_orders) >"$logs/g2-listed-not-seen.txt"
[ -s "$logs/g2-listed-not-seen.txt" ] &&
    fail G2 "an order: line of expected-differences is not decided by order at HEAD (g2-listed-not-seen.txt)"
echo "G2: known (listed in expected-differences): $(comm -12 <(decided "$logs/order-head.out") <(listed_orders) | paste -sd';')" | tee -a "$logs/gate.log"
diff <(decided "$logs/order-base0.out") <(decided_head) >"$logs/g2-base0-head.diff" \
    || fail G2 "the outcomes decided by a list's order are not BASE0's (g2-base0-head.diff)"
diff <(decided "$logs/order-main.out") <(decided_head) >"$logs/g2-main-head.diff" \
    || fail G2 "the outcomes decided by a list's order are not MAIN's (g2-main-head.diff)"
echo "G2: outcomes decided by order: BASE0 $(decided "$logs/order-base0.out" | wc -l), MAIN $(decided "$logs/order-main.out" | wc -l), HEAD $(decided "$logs/order-head.out" | wc -l); rows where only the state came out otherwise: BASE0 $(state_only "$logs/order-base0.out"), MAIN $(state_only "$logs/order-main.out"), HEAD $(state_only "$logs/order-head.out")" | tee -a "$logs/gate.log"
cat "$logs/g2-base0-head.diff" | tee -a "$logs/gate.log"
fi

# ------------------------------------------------------------------ the end
took=$(($(date +%s) - start))
status=0
{
    echo "end gate of $head_sha, took ${took}s, logs in $logs"
    for part in $parts; do
        if [ -z "${result[$part]:-}" ]; then
            echo "$part ok"
        else
            echo "$part FAILED: ${result[$part]}"
            status=1
        fi
    done
    not_run=
    for part in $all_parts; do wanted "$part" || not_run="$not_run $part"; done
    if [ -n "$not_run" ]; then
        echo "NOT RUN here:$not_run: a part gate, not the whole gate; the gate is whole only with the other machine's lines for those parts"
    else
        echo "every part ran here: the whole gate"
    fi
} | tee -a "$logs/gate.log"
echo "G6 on a host (a real keep, copied while the node runs): the lead's run, by ~/to-lead/takes-in-run.md" | tee -a "$logs/gate.log"
for part in $parts; do [ -n "${result[$part]:-}" ] && status=1; done
exit $status
