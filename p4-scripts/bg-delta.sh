#!/usr/bin/env bash
set -u
source ~/.cargo/env
export CARGO_INCREMENTAL=0
cd ~/p4work/base-tree && git checkout -q -- . && CARGO_TARGET_DIR=$HOME/p4work/base-target cargo run --release -q -p virtax-cluster --example order > ~/p4work/base4.txt 2> ~/p4work/base4.err
cd ~/virtax && cargo run --release -q -p virtax-cluster --example order > ~/p4work/mine4.txt 2> ~/p4work/mine4.err
wc -l ~/p4work/base4.txt ~/p4work/mine4.txt > ~/p4work/order4.diff
diff ~/p4work/base4.txt ~/p4work/mine4.txt >> ~/p4work/order4.diff; echo "diff exit $?" >> ~/p4work/order4.diff
names=$(grep -v '^#' cluster/tests/same-state/faults.d/tables-p4.list | grep -v '^$' | cut -d'|' -f1 | sed 's/@.*//' | tr '\n' ' ')
SAME_STATE_TARGET=$HOME/virtax/target/same-state-faults cluster/tests/same-state/faults $names > ~/p4work/faults4.log 2>&1; echo "exit $?" >> ~/p4work/faults4.log
