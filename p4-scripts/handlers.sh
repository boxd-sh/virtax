#!/usr/bin/env bash
set -u
cd /home/boxd/virtax
source ~/.cargo/env
export CARGO_INCREMENTAL=0
for f in host zone certificate secret registry access gate; do
  p=control/bin/src/$f.rs
  cp "$p" /tmp/mut-$f.rs
  if [ "$f" = gate ]; then
    perl -0pi -e 's/caller\(&\(self\.gate\.state\)\(\), /caller(&State::from((self.gate.state)().rest()), /' "$p"
  else
    perl -0pi -e 's/self\.state\(\)/std::sync::Arc::new(virtax_cluster::state::State::from(self.state().rest()))/g' "$p"
  fi
  if cmp -s "$p" /tmp/mut-$f.rs; then echo "$f: NOT SEEDED"; continue; fi
  out=$(timeout 1800 cargo test -q -p virtax-control --test held_kinds 2>&1)
  if grep -q "error\[" <<<"$out"; then echo "$f: DID NOT BUILD"; grep -m3 "error\[" <<<"$out";
  elif grep -q "test result: ok" <<<"$out"; then echo "$f: SURVIVED";
  else echo "$f: caught: $(grep -m1 -o "panicked at [^ ]*" <<<"$out") $(grep -m1 -A1 "panicked at" <<<"$out" | tail -1 | cut -c1-120)"; fi
  cp /tmp/mut-$f.rs "$p"
done
git status --short control/bin/src
