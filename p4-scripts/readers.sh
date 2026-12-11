#!/usr/bin/env bash
set -u
cd /home/boxd/virtax
source ~/.cargo/env
export CARGO_INCREMENTAL=0
verdict() { # name, output
  if grep -q "error\[" <<<"$2"; then echo "$1: DID NOT BUILD"; grep -m2 "error\[" <<<"$2";
  elif grep -q "test result: FAILED" <<<"$2"; then echo "$1: caught by $(grep -m1 -o "test [a-z_:]* \.\.\. FAILED\|panicked at [^ ]*" <<<"$2")";
  elif grep -q "test result: ok" <<<"$2"; then echo "$1: SURVIVED"; else echo "$1: ?"; tail -3 <<<"$2"; fi
}
mutate() { # name file line-or-0 perl test-command...
  local name=$1 file=$2 line=$3 sub=$4; shift 4
  cp "$file" /tmp/mut.bak
  if [ "$line" != 0 ]; then perl -pi -e "if (\$.==$line) { $sub }" "$file"; else perl -0pi -e "$sub" "$file"; fi
  if cmp -s "$file" /tmp/mut.bak; then echo "$name: NOT SEEDED"; return; fi
  out=$(timeout 1800 "$@" 2>&1)
  verdict "$name" "$out"
  cp /tmp/mut.bak "$file"
}
CTL=(cargo test -q -p virtax-control --test held_kinds)
mutate gate-keys-in-key-order control/bin/src/gate.rs 0 's/\.hashed\(&hashed\)/.scan(..).filter(|kept| kept.hash == hashed)/' cargo test -q -p virtax-control --bin virtax-control gate::
mutate list-keys-in-key-order control/bin/src/access.rs 488 's/\.of_person\(&caller\.person\)/.scan(..).filter(|kept| kept.key.as_ref().is_some_and(|key| key.of == caller.person))/' "${CTL[@]}"
mutate hosts-list-in-key-order control/bin/src/host.rs 107 's/\.in_order\(\)/.scan(..)/' "${CTL[@]}"
mutate zones-list-in-key-order control/bin/src/zone.rs 49 's/\.in_order\(\)/.scan(..)/' "${CTL[@]}"
mutate certificates-list-in-key-order control/bin/src/certificate.rs 154 's/\.in_order\(\)/.scan(..)/' "${CTL[@]}"
mutate credentials-list-in-key-order control/bin/src/registry.rs 21 's/\.in_order\(\)/.scan(..)/' "${CTL[@]}"
mutate stores-list-in-key-order control/bin/src/secret.rs 186 's/\.in_order\(\)/.scan(..)/' "${CTL[@]}"
for f in host zone certificate secret registry access; do
  mutate "$f-handlers-without-tables" control/bin/src/$f.rs 0 's/self\.state\(\)/std::sync::Arc::new(virtax_cluster::state::State::from(self.state().rest()))/g' "${CTL[@]}"
done
mutate host-get-without-tables control/bin/src/host.rs 92 's/self\.state\(\)/std::sync::Arc::new(virtax_cluster::state::State::from(self.state().rest()))/' "${CTL[@]}"
mutate ingress-view-rest-only ingress/bin/src/cluster.rs 0 's/\.\.view\(&repository\.merged\(\), kek\)/..view(&virtax_cluster::state::State::from(repository.state()), kek)/' cargo test -q -p virtax-ingress --test learned_names
mutate ingress-hosts-in-key-order ingress/bin/src/cluster.rs 0 's/(\.table::<virtax_cluster::state::Hosts>\(\)\n\s*)\.in_order\(\)/$1.scan(..)/' cargo test -q -p virtax-ingress --test learned_names
mutate worker-secret-rest-only worker/bin/src/real.rs 0 's/(fn secret\(&self, store: &str, name: &str\) -> Option<Vec<u8>> \{\n        let state = )self\.cluster\.repository\(\)\.merged\(\);/${1}virtax_cluster::state::State::from(self.cluster.repository().state());/' cargo test -q -p virtax-worker --bin virtax-worker secret_tests
mutate drop-alone-drops-the-kept cluster/src/apply/public.rs 0 's/\n        \.filter\(\|id\| Some\(id\.as_str\(\)\) != keep\)//' cargo test -q -p virtax-cluster --lib state::tests::hosts_secrets_regions
git status --short control ingress worker cluster/src
