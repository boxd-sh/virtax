"""The hosts and the control node as a night finds and leaves them, so that a slow night can be told from a noisy
one: preflight records them at the start of a night, and last again at its end, with what changed over the night.

Figures, at the start and at the end (all reading only, except the no-op changes timed against control):
- control_round_trip_ms, control_round_trip_ms_worst: ROUND_TRIPS timed `vx node include W` on ctl-0, for a worker W
  that is included already (a change the cluster agrees and applies, and that changes nothing: no event either);
  control_read_ms: as many timed `vx node get W`, what vx and the API cost without a change;
- control_memory_mib (the control program's resident memory), control_log_mib (its raft log on disk),
  control_rows_mib (the state it keeps on disk: the rows in state.rows alone. A cluster raised to rules 5 by a
  build before 0.1.10 still has the whole copy in state.sqlite, written at that raise and never read or written
  again, which is not counted; the figure is named apart from control_state_mib, which counted that file, so that
  no night compares the two);
- per host (each worker and ctl-0, the name with "_" for "-"): load_H (the 1-minute load), cpu_pressure_H,
  io_pressure_H and memory_pressure_H (the share of the last minute some task waited, in %), card_drops_H (the
  physical cards' receive, missed and transmit drops since the host started), and tcp_retransmit_percent_ctl_0
  (ctl-0's TCP segments retransmitted against those sent since it started).
At the end only, over the night (against what preflight kept in its hosts.json): busy_percent_H and steal_percent_H
(the CPUs' share busy and stolen), card_drops_night_H, tcp_retransmit_percent_night_ctl_0.
After every stage (nightly.main), a smaller record of control alone, as that stage leaves it, so that a night shows
where control climbs: control_after_memory_mib, control_after_anon_mib (its anonymous memory),
control_after_log_mib, control_after_rows_mib, control_after_round_trip_ms and control_after_read_ms
(AFTER_ROUND_TRIPS of each). They are context, never judged.
The control's figures are judged night to night (lower is better); the hosts' are context, never judged.
A host that cannot be read is said in the stage's log and notes; it fails nothing.

One check, at the end: no node's log says, over the night, that a copy of the state brought up to date by applying
a batch again ended elsewhere than the state itself (virtax.raft.copy.differed counts the same: every count comes
with that line). Preflight keeps how far each node's log went (control's, each worker's, the ingress node's); last
reads what each gained since, all of it.
"""

import json
import os
import shlex
import statistics
import subprocess
from pathlib import Path

import nightly

ROUND_TRIPS = 20
AFTER_ROUND_TRIPS = 5
KEEP = os.environ.get("NIGHTLY_CONTROL_KEEP", "/var/tmp/virtax-control")
FILE = "hosts.json"
INGRESS_LOG = os.environ.get("NIGHTLY_INGRESS_LOG", "/var/tmp/virtax-ingress/node/ingress.log")
# What a node logs when a copy of the state it brought up to date differs from the state (cluster/src/raft/machine.rs).
COPY_DIFFERED = "a batch applied again ended elsewhere than the first time"

# What a host says of itself, one "key value" a line, from /proc and /sys only.
READ = r"""
read l1 _ < /proc/loadavg; echo "load $l1"
for k in cpu io memory; do
    [ -r /proc/pressure/$k ] && awk -v k=$k '/^some/ { split($3, a, "="); print k "_pressure", a[2] }' /proc/pressure/$k
done
awk '/^cpu / { print "cpu_busy", $2 + $3 + $4 + $7 + $8; print "cpu_idle", $5 + $6; print "cpu_steal", $9 }' /proc/stat
n=0
for d in /sys/class/net/*; do
    [ -e "$d/device" ] || continue
    for c in rx_dropped rx_missed_errors tx_dropped; do n=$((n + $(cat "$d/statistics/$c" 2>/dev/null || echo 0))); done
done
echo "card_drops $n"
awk '/^Tcp:/ { if (h) { print "tcp_retrans", $13; print "tcp_out", $12; exit } h = 1 }' /proc/net/snmp
"""

CONTROL_READ = r"""
p=$(cat {keep}/ctl-0.pid 2>/dev/null)
[ -n "$p" ] && awk '/^VmRSS:/ {{ print "control_rss_kib", $2 }} /^RssAnon:/ {{ print "control_anon_kib", $2 }}' /proc/$p/status
du -sk {keep}/ctl-0/control/log 2>/dev/null | awk '{{ print "control_log_kib", $1 }}'
du -sk {keep}/ctl-0/control/state.rows 2>/dev/null | awk '{{ print "control_rows_kib", $1 }}'
"""

TIMED = r"""
import json, subprocess, sys, time
vx, node, times = sys.argv[1], sys.argv[2], int(sys.argv[3])
def timed(*args):
    began = time.perf_counter()
    done = subprocess.run([vx, *args], capture_output=True)
    return (time.perf_counter() - began) * 1000, done.returncode
reads = [timed("node", "get", node) for _ in range(times)]
writes = [timed("node", "include", node) for _ in range(times)]
print(json.dumps({"reads": reads, "writes": writes}))
"""


def said(text):
    """The "key value" lines of TEXT as numbers."""
    found = {}
    for line in text.splitlines():
        words = line.split()
        if len(words) == 2:
            try:
                found[words[0]] = float(words[1])
            except ValueError:
                pass
    return found


def slug(host):
    return host.replace("-", "_")


def placements(stage):
    """Each worker's placement, as the cluster has it now: {name: "included" | "excluded"}."""
    ok, nodes, _ = stage.vx("node", "list", timeout=60)
    members = (nodes.get("members") or []) if ok and isinstance(nodes, dict) else []
    return {m.get("name"): m.get("placement") for m in members if m.get("kind") == "worker"}


def round_trips(stage, times=ROUND_TRIPS):
    """TIMES timed no-op changes and as many reads, on ctl-0: {"reads": [ms], "writes": [ms]} or None."""
    worker = next((name for name, placed in sorted(placements(stage).items()) if placed == "included"), None)
    if not worker:
        stage.say("hosts: no worker is included, so no no-op change is timed against control")
        return None
    command = (f"source ~/virtax-env >/dev/null 2>&1 && python3 -I - {shlex.quote(stage.vx_path)} "
               f"{shlex.quote(worker)} {times}")
    try:
        done = subprocess.run(nightly.SSH + [nightly.CONTROL, command], input=TIMED, capture_output=True, text=True,
                              timeout=300)
        timed = json.loads(done.stdout.strip().splitlines()[-1])
    except (subprocess.TimeoutExpired, json.JSONDecodeError, IndexError) as error:
        stage.say(f"hosts: the round trips to control were not timed: {error}")
        return None
    if placements(stage).get(worker) != "included":
        stage.say(f"hosts: {worker} is no longer included after the round trips: someone changed it meanwhile")
    failed = sum(1 for _, code in timed["reads"] + timed["writes"] if code != 0)
    if failed:
        stage.say(f"hosts: {failed} of the timed vx calls failed; only the ones that worked are counted")
    return {kind: [ms for ms, code in timed[kind] if code == 0] for kind in ("reads", "writes")}


def read_hosts(stage):
    """Each host's own words: {host: {key: number}}; a host that cannot be read is left out and said."""
    hosts = {}
    for host in [*nightly.WORKERS, nightly.CONTROL]:
        script = READ + (CONTROL_READ.format(keep=shlex.quote(KEEP)) if host == nightly.CONTROL else "")
        status, out, err = nightly.ssh(host, script, timeout=60)
        if status != 0 and not out:
            stage.say(f"hosts: {host} cannot be read: {err.strip()[:200]}")
            stage.notes.append(f"{host} could not be read for the hosts' record.")
            continue
        hosts[host] = said(out)
    return hosts


def node_logs():
    """Each node's log: [(host, path)], those that can be found."""
    logs = [(nightly.CONTROL, f"{KEEP}/ctl-0.log"), (nightly.CONTROL, INGRESS_LOG)]
    for worker in nightly.WORKERS:
        path = nightly.worker_log(worker)
        if path:
            logs.append((worker, path))
    return logs


def log_offsets(stage):
    """How far each node's log goes now: [[host, path, bytes]]."""
    offsets = []
    for host, path in node_logs():
        size = nightly.log_size(host, path)
        if size is None:
            stage.say(f"hosts: {host}:{path} cannot be read, so it is not checked at the end")
            continue
        offsets.append([host, path, size])
    return offsets


def copies_differed(stage):
    """At the end: the check that no node's log gained, since preflight, the line of a copy that differed."""
    start_file = stage.out.parent / "preflight" / FILE if stage.out else None
    try:
        offsets = json.loads(start_file.read_text())["logs"]
    except (AttributeError, OSError, ValueError, KeyError):
        stage.say("hosts: preflight did not keep where the nodes' logs went, so they are read whole")
        offsets = [[host, path, 0] for host, path in node_logs()]
    found = []
    for host, path, since in offsets:
        size = nightly.log_size(host, path)
        if size is None:
            continue
        lines = nightly.log_lines(host, path, since if size >= since else 0, COPY_DIFFERED, most=1 << 40)
        found.extend(f"{host}:{path}: {line.strip()[:300]}" for line in lines)
    stage.check("no node found a copy of the state that differs from the state", not found,
                "; ".join(found[:3]) if found else "")


def record(stage, when):
    """The record at WHEN ("start" or "end") as figures, kept in the stage's FILE; at the end also what changed
    since preflight's."""
    try:
        hosts = read_hosts(stage)
        timed = round_trips(stage)
    except Exception as error:  # noqa: BLE001: the record never stops a stage
        stage.say(f"hosts: the record at the {when} was not taken: {type(error).__name__}: {error}")
        if when == "end":
            copies_differed(stage)
        return
    if timed and timed["writes"]:
        stage.figure("control_round_trip_ms", statistics.median(timed["writes"]), "ms", "lower")
        stage.figure("control_round_trip_ms_worst", max(timed["writes"]), "ms", "lower")
    if timed and timed["reads"]:
        stage.figure("control_read_ms", statistics.median(timed["reads"]), "ms", "lower")
    control = hosts.get(nightly.CONTROL, {})
    for key, name in (("control_rss_kib", "control_memory_mib"), ("control_log_kib", "control_log_mib"),
                      ("control_rows_kib", "control_rows_mib")):
        if key in control:
            stage.figure(name, control[key] / 1024, "MiB", "lower")
    for host, words in hosts.items():
        h = slug(host)
        if "load" in words:
            stage.figure(f"load_{h}", words["load"], "", None)
        for kind in ("cpu", "io", "memory"):
            if f"{kind}_pressure" in words:
                stage.figure(f"{kind}_pressure_{h}", words[f"{kind}_pressure"], "%", None)
        if "card_drops" in words:
            stage.figure(f"card_drops_{h}", int(words["card_drops"]), "packets", None)
    if control.get("tcp_out"):
        stage.figure(f"tcp_retransmit_percent_{slug(nightly.CONTROL)}",
                     control.get("tcp_retrans", 0) * 100 / control["tcp_out"], "%", None)
    kept = {"when": when, "at": nightly.now(), "hosts": hosts, "round_trips": timed}
    if when == "start":
        kept["logs"] = log_offsets(stage)
    stage.write(FILE, json.dumps(kept, indent=2) + "\n")
    if when == "end":
        over_the_night(stage, hosts)
        copies_differed(stage)
    if timed and timed["writes"] and timed["reads"]:
        stage.notes.append(f"Control's round trip at the {when}: {statistics.median(timed['writes']):.1f} ms "
                           f"(a read alone {statistics.median(timed['reads']):.1f} ms).")



def over_the_night(stage, hosts):
    """What changed on each host since preflight's record: busy and stolen CPU, card drops, ctl-0's retransmits."""
    start_file = stage.out.parent / "preflight" / FILE if stage.out else None
    try:
        start = json.loads(start_file.read_text())["hosts"]
    except (AttributeError, OSError, ValueError, KeyError):
        stage.say("hosts: preflight's record is not here, so nothing is said over the night")
        return
    for host, now in hosts.items():
        then = start.get(host)
        if not then:
            continue
        h = slug(host)
        ticks = {key: now.get(key, 0) - then.get(key, 0) for key in ("cpu_busy", "cpu_idle", "cpu_steal")}
        total = ticks["cpu_busy"] + ticks["cpu_idle"] + ticks["cpu_steal"]
        if total > 0 and min(ticks.values()) >= 0:
            stage.figure(f"busy_percent_{h}", ticks["cpu_busy"] * 100 / total, "%", None)
            stage.figure(f"steal_percent_{h}", ticks["cpu_steal"] * 100 / total, "%", None)
        if "card_drops" in now and "card_drops" in then and now["card_drops"] >= then["card_drops"]:
            stage.figure(f"card_drops_night_{h}", int(now["card_drops"] - then["card_drops"]), "packets", None)
        sent = now.get("tcp_out", 0) - then.get("tcp_out", 0)
        if host == nightly.CONTROL and sent > 0:
            stage.figure(f"tcp_retransmit_percent_night_{h}",
                         (now.get("tcp_retrans", 0) - then.get("tcp_retrans", 0)) * 100 / sent, "%", None)


def after_stage(stage):
    """Control as the stage leaves it, as the stage's own context figures (control_after_*): its memory, its log and
    state on disk, and AFTER_ROUND_TRIPS timed no-op changes and reads. Reading only, but for those no-op changes;
    it never fails the stage."""
    try:
        status, out, err = nightly.ssh(nightly.CONTROL, CONTROL_READ.format(keep=shlex.quote(KEEP)), timeout=60)
        control = said(out) if status == 0 or out else {}
        timed = round_trips(stage, AFTER_ROUND_TRIPS)
    except Exception as error:  # noqa: BLE001: the record never stops a stage
        stage.say(f"hosts: control was not read after the stage: {type(error).__name__}: {error}")
        return
    for key, name in (("control_rss_kib", "control_after_memory_mib"), ("control_anon_kib", "control_after_anon_mib"),
                      ("control_log_kib", "control_after_log_mib"), ("control_rows_kib", "control_after_rows_mib")):
        if key in control:
            stage.figure(name, control[key] / 1024, "MiB", None)
    if timed and timed["writes"]:
        stage.figure("control_after_round_trip_ms", statistics.median(timed["writes"]), "ms", None)
    if timed and timed["reads"]:
        stage.figure("control_after_read_ms", statistics.median(timed["reads"]), "ms", None)
