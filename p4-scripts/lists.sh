#!/usr/bin/env bash
set -u
cd /home/boxd/virtax
source ~/.cargo/env
export CARGO_INCREMENTAL=0
run() {
  out=$(timeout 1800 cargo test -q -p virtax-control --test held_kinds 2>&1)
  if grep -q "error\[" <<<"$out"; then echo "$1: DID NOT BUILD"; elif grep -q "test result: ok" <<<"$out"; then echo "$1: SURVIVED"; else echo "$1: caught: $(grep -m1 -A3 "panicked at" <<<"$out" | grep -m1 "left\|right\|order" | cut -c1-100)"; fi
}
cp control/bin/src/host.rs /tmp/m-host.rs
perl -0pi -e 's/(\.table::<virtax_cluster::state::Hosts>\(\)\n\s*)\.in_order\(\)/$1.scan(..)/' control/bin/src/host.rs
cmp -s control/bin/src/host.rs /tmp/m-host.rs && echo "hosts-list: NOT SEEDED" || run hosts-list-in-key-order
cp /tmp/m-host.rs control/bin/src/host.rs
p=cluster/src/state/hosts_secrets_regions.rs
cp $p /tmp/m-k.rs
perl -0pi -e 's/self\.by_in_order::<KeyByOf>\(/self.by::<KeyByOf>(/' $p
cmp -s $p /tmp/m-k.rs && echo "keys-of: NOT SEEDED" || run keys-of-person-in-key-order
cp /tmp/m-k.rs $p
git status --short control cluster/src/state
