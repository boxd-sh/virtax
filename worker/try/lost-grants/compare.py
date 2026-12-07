# Compares the segment headers the pool holds (virtax-poolread headers, run on a worker) with control's record
# (a copy of a control node's state.sqlite, opened read-only), and prints every place whose header names a
# layer control still knows while control does not hold that place for it: the places a storage server wrote
# that control has as free, or holds for another layer. Nothing is written anywhere but standard output.
# Field numbers are cluster/proto/virtax/cluster/{cluster,storage}.proto's: State.volumes 15, segments 16,
# layers 17; Volume.chain 3, ChainLayer.layer 1; Segment on 1, at 2, free 3, held 4 (by 1, layer 2), sealed 5
# (layer 1); StoredLayer.layer 1; StoredLayerName disk 1, memory 2, state 3.
# usage: python3 compare.py STATE_SQLITE HEADERS_TSV
import json
import sqlite3
import sys
from collections import defaultdict


def varint(data, at):
    value = shift = 0
    while True:
        byte = data[at]
        at += 1
        value |= (byte & 0x7F) << shift
        if byte < 0x80:
            return value, at
        shift += 7


def fields(data):
    at = 0
    while at < len(data):
        key, at = varint(data, at)
        number, kind = key >> 3, key & 7
        if kind == 0:
            value, at = varint(data, at)
        elif kind == 1:
            value, at = data[at:at + 8], at + 8
        elif kind == 2:
            length, at = varint(data, at)
            value, at = data[at:at + length], at + length
        elif kind == 5:
            value, at = data[at:at + 4], at + 4
        else:
            raise ValueError(f"wire type {kind} at {at}")
        yield number, value


KINDS = {1: "disk", 2: "memory", 3: "state"}


def layer_name(data):
    for number, value in fields(data):
        if number in KINDS:
            return (KINDS[number], value.decode())
    return None


def segment(data):
    out = {"on": "", "at": 0, "use": "free", "by": None, "layer": None}
    for number, value in fields(data):
        if number == 1:
            out["on"] = value.decode()
        elif number == 2:
            out["at"] = value
        elif number == 3:
            out["use"] = "free"
        elif number == 4:
            out["use"] = "held"
            for n, v in fields(value):
                if n == 1:
                    out["by"] = v.decode()
                elif n == 2:
                    out["layer"] = layer_name(v)
        elif number == 5:
            out["use"] = "sealed"
            for n, v in fields(value):
                if n == 1:
                    out["layer"] = layer_name(v)
    return out


def header_class(kind):
    return {"log": "disk", "map": "disk", "checkpoint": "disk", "memory": "memory", "state": "state"}.get(kind)


connection = sqlite3.connect(f"file:{sys.argv[1]}?mode=ro", uri=True)
applied, state = connection.execute("SELECT applied, state FROM kept").fetchone()
connection.close()
print(json.dumps({"applied": (json.loads(applied) or {}).get("index")}))

places = {}
known = set()
live = set()
for number, value in fields(state):
    if number == 16:
        record = segment(value)
        places[(record["on"], record["at"])] = record
        if record["layer"]:
            known.add(record["layer"])
    elif number == 15:
        chain = []
        for n, v in fields(value):
            if n == 3:
                name, is_live = None, 0
                for m, w in fields(v):
                    if m == 1:
                        name = w.decode()
                    elif m == 2:
                        is_live = w
                if name:
                    known.add(("disk", name))
                    if is_live == 1:
                        live.add(("disk", name))
    elif number == 17:
        for n, v in fields(value):
            if n == 1:
                name = layer_name(v)
                if name:
                    known.add(name)

headers = []
with open(sys.argv[2]) as tsv:
    next(tsv)
    for line in tsv:
        pool, at, has, kind, ordinal, size, place, layer, node = line.rstrip("\n").split("\t")
        if has != "segment":
            continue
        headers.append({"on": pool, "at": int(at), "kind": kind, "ordinal": int(ordinal), "place": int(place),
                        "layer": (header_class(kind), layer), "node": node})

def holds(record, layer):
    return record is not None and record["use"] in ("held", "sealed") and record["layer"] == layer

held_by_layer = defaultdict(list)
for h in headers:
    if holds(places.get((h["on"], h["at"])), h["layer"]):
        held_by_layer[h["layer"]].append(h)

counts = defaultdict(int)
suspected = set()
for h in headers:
    record = places.get((h["on"], h["at"]))
    if holds(record, h["layer"]):
        counts["held for its layer"] += 1
        continue
    if h["place"] != h["at"]:
        counts["header of another place"] += 1
        continue
    if h["layer"] not in known:
        counts["layer control no longer knows"] += 1
        continue
    same = [o for o in held_by_layer[h["layer"]] if o["kind"] == h["kind"] and o["ordinal"] == h["ordinal"]]
    if same:
        counts["superseded by a held place of the same kind and ordinal"] += 1
        continue
    use = "missing from control" if record is None else record["use"]
    other = record["layer"] if record is not None and record["use"] in ("held", "sealed") else None
    held_logs = [o["ordinal"] for o in held_by_layer[h["layer"]] if o["kind"] == "log"]
    held_kinds = {o["kind"] for o in held_by_layer[h["layer"]]}
    if other is not None:
        why = f"control holds this place for another layer, {other[0]} {other[1]} ({record['use']}, by {record['by']})"
    elif h["kind"] == "log" and (not held_logs or h["ordinal"] > max(held_logs)):
        why = f"log segment {h['ordinal']} past every log segment control holds for the layer ({max(held_logs) if held_logs else 'none'})"
    elif h["kind"] != "log" and h["kind"] not in held_kinds:
        why = f"a {h['kind']} segment of a layer control holds no {h['kind']} segment for"
    elif h["layer"] in live and h["kind"] == "log" and held_logs and h["ordinal"] >= min(held_logs):
        counts["SUSPECT"] += 1
        suspected.add(h["layer"])
        print(json.dumps({"suspect": "a log segment of a live layer, inside the ordinals control holds for it: "
                          "given back, or a grant lost before later ones; the layer's map tells (see the check below)",
                          "pool": h["on"], "at": h["at"], "ordinal": h["ordinal"], "layer": h["layer"][1],
                          "writer": h["node"], "control": use}, sort_keys=True))
        continue
    else:
        counts["an older segment given back"] += 1
        continue
    counts["FLAGGED"] += 1
    print(json.dumps({"flag": why, "pool": h["on"], "at": h["at"], "kind": h["kind"], "ordinal": h["ordinal"],
                      "layer": h["layer"][1], "writer": h["node"], "control": use}, sort_keys=True))
for layer in sorted(suspected):
    print(json.dumps({"held_places_of": layer[1], "places": sorted(
        [o["on"], o["at"]] for o in held_by_layer[layer])}, sort_keys=True))
print(json.dumps({"headers": len(headers), **counts}, sort_keys=True))
