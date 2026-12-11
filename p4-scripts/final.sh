#!/usr/bin/env bash
set -u
cd /home/boxd/virtax
source ~/.cargo/env
export CARGO_INCREMENTAL=0
echo "HEAD $(git rev-parse HEAD)"
step() { local name=$1; shift; local out; out=$("$@" 2>&1); local code=$?; echo "== $name exit $code"; grep -E "^test result|panicked at|FAILED|^error" <<<"$out" | grep -v "^test result: ok. 0 passed" | head -40; }
step fmt cargo fmt --all --check
step clippy env CARGO_BUILD_WARNINGS=deny cargo clippy --workspace --all-targets -- -D warnings
step cluster cargo test -p virtax-cluster
step order-tests cargo test -p virtax-cluster --examples
step control cargo test -p virtax-control
step ingress cargo test -p virtax-ingress
step worker cargo test -p virtax-worker
step cli cargo test -p virtax-cli
step sdk cargo test -p virtax-sdk
step client cargo test -p virtax-client
cargo run --release -q -p virtax-cluster --example order > ~/p4work/mine5.txt 2> ~/p4work/mine5.err; echo "== order exit $?"
diff ~/p4work/base4.txt ~/p4work/mine5.txt > ~/p4work/order5.diff; echo "== order diff exit $? ($(wc -l < ~/p4work/mine5.txt) lines each: $(wc -l < ~/p4work/base4.txt))"
echo DONE
