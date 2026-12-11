import { afterEach, expect, test } from "bun:test";
import { connect, VirtaxError, type Client, type Failure } from "@virtax/sdk";
import { known } from "../src/internal/failures.js";
import { waitForLeaderUpTo } from "../src/internal/wire.js";
import { fake, Failed, type Fake } from "../src/testing/fake.js";

let server: Fake | undefined;
let client: Client | undefined;

afterEach(async () => {
  waitForLeaderUpTo(undefined);
  await client?.close();
  await server?.close();
  client = undefined;
  server = undefined;
});

type Row = [code: Failure["code"], name: string | undefined, cls: Failure["class"], reason: string, wire: Record<string, unknown>, expected: Failure];

/** Every failure the SDK types, as control sends it: its detail by name with its fields as the wire carries them, or its sentence alone where control sends no detail; and the very object a caller gets. */
const rows: Row[] = [
  ["no-such-network", "virtax.machine.NoSuchNetwork", "missing", "no such network", {"network": "net_1"}, {"class": "missing", "code": "no-such-network", "network": "net_1", "message": "no such network"}],
  ["no-such-disk", "virtax.machine.NoSuchDisk", "missing", "no such disk", {"disk": "dsk_1"}, {"class": "missing", "code": "no-such-disk", "disk": "dsk_1", "message": "no such disk"}],
  ["no-such-machine", "virtax.machine.NoSuchMachine", "missing", "no such machine", {"machine": "mch_1"}, {"class": "missing", "code": "no-such-machine", "machine": "mch_1", "message": "no such machine"}],
  ["no-such-point", "virtax.machine.NoSuchPoint", "missing", "no such point", {"point": "pnt_1"}, {"class": "missing", "code": "no-such-point", "point": "pnt_1", "message": "no such point"}],
  ["no-such-node", "virtax.control.cluster.NoSuchNode", "missing", "no such node", {"node": "worker-1"}, {"class": "missing", "code": "no-such-node", "node": "worker-1", "message": "no such node"}],
  ["no-such-node", "virtax.cluster.NoSuchNode", "missing", "no such node", {"node": "worker-1"}, {"class": "missing", "code": "no-such-node", "node": "worker-1", "message": "no such node"}],
  ["no-such-range", "virtax.cluster.NoSuchRange", "missing", "no such range", {"range": "public"}, {"class": "missing", "code": "no-such-range", "range": "public", "message": "no such range"}],
  ["no-such-port", "virtax.cluster.NoSuchPort", "missing", "no such public port", {"port": "prt_1"}, {"class": "missing", "code": "no-such-port", "port": "prt_1", "message": "no such public port"}],
  ["no-such-device", "virtax.machine.NoSuchDevice", "missing", "the machine has no block or net of this name", {"name": "web"}, {"class": "missing", "code": "no-such-device", "name": "web", "message": "the machine has no block or net of this name"}],
  ["no-such-host", "virtax.cluster.NoSuchHost", "missing", "no such host", {"host": "hst_1"}, {"class": "missing", "code": "no-such-host", "host": "hst_1", "message": "no such host"}],
  ["no-such-zone", "virtax.cluster.NoSuchZone", "missing", "no such zone", {"zone": "zon_1"}, {"class": "missing", "code": "no-such-zone", "zone": "zon_1", "message": "no such zone"}],
  ["no-such-record", "virtax.cluster.NoSuchRecord", "missing", "the zone has no such record", {"name": "web", "kind": "RECORD_KIND_AAAA"}, {"class": "missing", "code": "no-such-record", "name": "web", "kind": "aaaa", "message": "the zone has no such record"}],
  ["no-such-issuer", "virtax.cluster.NoSuchIssuer", "missing", "the configuration has no such issuer", {"issuer": "letsencrypt"}, {"class": "missing", "code": "no-such-issuer", "issuer": "letsencrypt", "message": "the configuration has no such issuer"}],
  ["no-such-certificate", "virtax.cluster.NoSuchCertificate", "missing", "no such certificate", {"certificate": "crt_1"}, {"class": "missing", "code": "no-such-certificate", "certificate": "crt_1", "message": "no such certificate"}],
  ["no-such-store", "virtax.machine.NoSuchStore", "missing", "no such secret store", {"store": "sto_1"}, {"class": "missing", "code": "no-such-store", "store": "sto_1", "message": "no such secret store"}],
  ["no-such-key", "virtax.control.access.NoSuchKey", "missing", "no such API key", {"key": "key_1"}, {"class": "missing", "code": "no-such-key", "key": "key_1", "message": "no such API key"}],
  ["no-such-key", "virtax.cluster.NoSuchKey", "missing", "no such API key", {"key": "key_1"}, {"class": "missing", "code": "no-such-key", "key": "key_1", "message": "no such API key"}],
  ["no-such-pairing", "virtax.control.access.NoSuchPairing", "missing", "no program is waiting with this code; it may have taken too long", {}, {"class": "missing", "code": "no-such-pairing", "message": "no program is waiting with this code; it may have taken too long"}],
  ["no-such-secret", "virtax.machine.NoSuchSecret", "missing", "no such secret", {"secret": {"store": "sto_1", "name": "secret"}}, {"class": "missing", "code": "no-such-secret", "store": "sto_1", "name": "secret", "message": "no such secret"}],
  ["no-such-credential", "virtax.machine.NoSuchCredential", "missing", "no such registry credential", {"credential": "rgc_1"}, {"class": "missing", "code": "no-such-credential", "credential": "rgc_1", "message": "no such registry credential"}],
  ["network-in-use", "virtax.machine.NetworkInUse", "conflict", "machines still have nets on the network", {"network": "net_1"}, {"class": "conflict", "code": "network-in-use", "network": "net_1", "message": "machines still have nets on the network"}],
  ["disk-in-use", "virtax.machine.DiskInUse", "conflict", "a machine has the disk as a block", {"disk": "dsk_1", "machine": "mch_1"}, {"class": "conflict", "code": "disk-in-use", "disk": "dsk_1", "machine": "mch_1", "message": "a machine has the disk as a block"}],
  ["disk-frozen", "virtax.machine.DiskFrozen", "conflict", "a frozen disk can be copied, and no machine can have it as a block", {"disk": "dsk_1"}, {"class": "conflict", "code": "disk-frozen", "disk": "dsk_1", "message": "a frozen disk can be copied, and no machine can have it as a block"}],
  ["disk-held-by-point", "virtax.machine.DiskHeld", "conflict", "a point still has the disk", {"disk": "dsk_1", "point": "pnt_1"}, {"class": "conflict", "code": "disk-held-by-point", "disk": "dsk_1", "point": "pnt_1", "message": "a point still has the disk"}],
  ["disk-not-let-go", "virtax.machine.DiskNotLetGo", "conflict", "another worker has not let the disk go yet", {"disk": "dsk_1", "worker": "worker-2"}, {"class": "conflict", "code": "disk-not-let-go", "disk": "dsk_1", "worker": "worker-2", "message": "another worker has not let the disk go yet"}],
  ["not-ready", "virtax.machine.NotReady", "conflict", "it is still being made", {"disk": "dsk_1"}, {"class": "conflict", "code": "not-ready", "disk": "dsk_1", "message": "it is still being made"}],
  ["not-ready", "virtax.machine.NotReady", "conflict", "it is still being made", {"point": "pnt_1"}, {"class": "conflict", "code": "not-ready", "point": "pnt_1", "message": "it is still being made"}],
  ["point-failed", "virtax.machine.PointFailed", "conflict", "the point could not be kept, and never becomes ready", {"point": "pnt_1", "why": "its worker went away"}, {"class": "conflict", "code": "point-failed", "point": "pnt_1", "why": "its worker went away", "message": "the point could not be kept, and never becomes ready"}],
  ["wrong-phase", "virtax.machine.WrongPhase", "conflict", "the machine cannot do this in the phase it is in", {"phase": "PHASE_RUNNING", "toward": "PHASE_RUNNING"}, {"class": "conflict", "code": "wrong-phase", "phase": "running", "toward": "running", "message": "the machine cannot do this in the phase it is in"}],
  ["devices-do-not-line-up", "virtax.machine.Mismatch", "conflict", "the devices do not line up with the point the machine is to start from", {"device": "eth0"}, {"class": "conflict", "code": "devices-do-not-line-up", "device": "eth0", "message": "the devices do not line up with the point the machine is to start from"}],
  ["node-not-drained", "virtax.cluster.NotDrained", "conflict", "the worker still has machines on it", {"node": "worker-1"}, {"class": "conflict", "code": "node-not-drained", "node": "worker-1", "message": "the worker still has machines on it"}],
  ["not-arriving", "virtax.cluster.NotArriving", "conflict", "the machine is not between two workers", {"machine": "mch_1"}, {"class": "conflict", "code": "not-arriving", "machine": "mch_1", "message": "the machine is not between two workers"}],
  ["not-arriving", "virtax.control.machine.NotArriving", "conflict", "the machine is not between two workers", {"machine": "mch_1"}, {"class": "conflict", "code": "not-arriving", "machine": "mch_1", "message": "the machine is not between two workers"}],
  ["runs-there", "virtax.cluster.RunsThere", "conflict", "the worker the machine moved to runs it", {"machine": "mch_1", "on": "worker-3"}, {"class": "conflict", "code": "runs-there", "machine": "mch_1", "on": "worker-3", "message": "the worker the machine moved to runs it"}],
  ["not-heard", "virtax.control.machine.NotHeard", "conflict", "the worker the machine moved to has not said whether it runs the machine", {"machine": "mch_1", "on": "worker-3"}, {"class": "conflict", "code": "not-heard", "machine": "mch_1", "on": "worker-3", "message": "the worker the machine moved to has not said whether it runs the machine"}],
  ["address-taken", "virtax.machine.AddressTaken", "conflict", "another net in the cluster has the address", {"address": "192.0.2.1"}, {"class": "conflict", "code": "address-taken", "address": "192.0.2.1", "message": "another net in the cluster has the address"}],
  ["port-taken", "virtax.cluster.PortTaken", "conflict", "the port is taken", {"port": 50000, "address": "192.0.2.1"}, {"class": "conflict", "code": "port-taken", "port": 50000, "address": "192.0.2.1", "message": "the port is taken"}],
  ["host-name-taken", "virtax.cluster.HostNameTaken", "conflict", "another host has this name in DNS", {"hostname": "a.example.com"}, {"class": "conflict", "code": "host-name-taken", "hostname": "a.example.com", "message": "another host has this name in DNS"}],
  ["zone-taken", "virtax.cluster.ZoneTaken", "conflict", "another zone already covers this name, or a name under it", {"zone": "zon_1"}, {"class": "conflict", "code": "zone-taken", "zone": "zon_1", "message": "another zone already covers this name, or a name under it"}],
  ["made-by-cluster", "virtax.cluster.MadeByCluster", "conflict", "the cluster made this record, and only the cluster changes it", {"name": "web", "kind": "RECORD_KIND_AAAA"}, {"class": "conflict", "code": "made-by-cluster", "name": "web", "kind": "aaaa", "message": "the cluster made this record, and only the cluster changes it"}],
  ["zone-in-use", "virtax.cluster.ZoneInUse", "conflict", "hosts or certificates still use names in the zone", {"zone": "zon_1"}, {"class": "conflict", "code": "zone-in-use", "zone": "zon_1", "message": "hosts or certificates still use names in the zone"}],
  ["certificate-in-use", "virtax.cluster.CertificateInUse", "conflict", "hosts still show the certificate", {"certificate": "crt_1"}, {"class": "conflict", "code": "certificate-in-use", "certificate": "crt_1", "message": "hosts still show the certificate"}],
  ["secret-in-use", "virtax.machine.SecretInUse", "conflict", "something still refers to the secret", {"secret": {"store": "sto_1", "name": "secret"}}, {"class": "conflict", "code": "secret-in-use", "store": "sto_1", "name": "secret", "message": "something still refers to the secret"}],
  ["store-in-use", "virtax.machine.StoreInUse", "conflict", "something still refers to a secret in the store", {"store": "sto_1"}, {"class": "conflict", "code": "store-in-use", "store": "sto_1", "message": "something still refers to a secret in the store"}],
  ["no-init-inside", "virtax.machine.NoInit", "conflict", "nothing of virtax runs inside an efi machine", {"machine": "mch_1"}, {"class": "conflict", "code": "no-init-inside", "machine": "mch_1", "message": "nothing of virtax runs inside an efi machine"}],
  ["name-twice", "virtax.machine.NameTwice", "invalid", "two devices of a machine have the same name", {"name": "web"}, {"class": "invalid", "code": "name-twice", "name": "web", "message": "two devices of a machine have the same name"}],
  ["rule-not-read", "virtax.machine.RuleNotRead", "invalid", "a part of a rule cannot be read", {"rule": 1, "what": "WHAT_TO"}, {"class": "invalid", "code": "rule-not-read", "rule": 1, "what": "to", "message": "a part of a rule cannot be read"}],
  ["not-given", "virtax.NotGiven", "invalid", "the request leaves out ttl", {"field": "ttl"}, {"class": "invalid", "code": "not-given", "field": "ttl", "message": "the request leaves out ttl"}],
  ["not-a-worker", "virtax.cluster.NotWorker", "invalid", "the node is not a worker", {"node": "worker-1"}, {"class": "invalid", "code": "not-a-worker", "node": "worker-1", "message": "the node is not a worker"}],
  ["not-in-range", "virtax.cluster.NotInRange", "invalid", "the address is not one of the range's", {"address": "192.0.2.1"}, {"class": "invalid", "code": "not-in-range", "address": "192.0.2.1", "message": "the address is not one of the range's"}],
  ["not-for-ports", "virtax.cluster.NotForPorts", "invalid", "the range's addresses are for hosts, and none of their ports is given out", {"range": "public"}, {"class": "invalid", "code": "not-for-ports", "range": "public", "message": "the range's addresses are for hosts, and none of their ports is given out"}],
  ["port-not-given", "virtax.cluster.PortNotGiven", "invalid", "the range never gives out this port", {"range": "public", "port": 50000}, {"class": "invalid", "code": "port-not-given", "range": "public", "port": 50000, "message": "the range never gives out this port"}],
  ["not-a-port", "virtax.control.port.NotAPort", "invalid", "this is not a port, or not a span of ports", {"port": 70000}, {"class": "invalid", "code": "not-a-port", "port": 70000, "message": "this is not a port, or not a span of ports"}],
  ["not-a-port", "virtax.control.port.NotAPort", "invalid", "this is not a port, or not a span of ports", {"ports": {"from": 100, "to": 50}}, {"class": "invalid", "code": "not-a-port", "ports": {"from": 100, "to": 50}, "message": "this is not a port, or not a span of ports"}],
  ["over-limit", "virtax.machine.OverLimit", "invalid", "a name, a label or a tag is longer than it may be, or there are too many of something", {"what": "WHAT_FROM"}, {"class": "invalid", "code": "over-limit", "what": "from", "message": "a name, a label or a tag is longer than it may be, or there are too many of something"}],
  ["no-such-gateway", "virtax.cluster.NoSuchGateway", "missing", "no such gateway", {"gateway": "gtw_1"}, {"class": "missing", "code": "no-such-gateway", "gateway": "gtw_1", "message": "no such gateway"}],
  ["not-a-key", "virtax.cluster.NotAKey", "invalid", "this is not a public key in OpenSSH's form", {}, {"class": "invalid", "code": "not-a-key", "message": "this is not a public key in OpenSSH's form"}],
  ["rules-not-agreed", "virtax.control.machine.RulesNotAgreed", "unavailable", "the cluster's nodes do not all run a build that can do this yet", {"needs": 2, "agreed": 1, "waits_for": ["waits_for-1"]}, {"class": "unavailable", "code": "rules-not-agreed", "needs": 2, "agreed": 1, "waitsFor": ["waits_for-1"], "message": "the cluster's nodes do not all run a build that can do this yet"}],
  ["not-in-zone", "virtax.cluster.NotInZone", "invalid", "the name is not in the zone", {"name": "web", "zone": "zon_1"}, {"class": "invalid", "code": "not-in-zone", "name": "web", "zone": "zon_1", "message": "the name is not in the zone"}],
  ["no-issuer", "virtax.cluster.NoIssuer", "invalid", "no certificate and no issuer were given, and the configuration names no default issuer", {}, {"class": "invalid", "code": "no-issuer", "message": "no certificate and no issuer were given, and the configuration names no default issuer"}],
  ["not-covered", "virtax.cluster.NotCovered", "invalid", "the certificate does not cover the host's name in DNS", {"certificate": "crt_1", "hostname": "a.example.com"}, {"class": "invalid", "code": "not-covered", "certificate": "crt_1", "hostname": "a.example.com", "message": "the certificate does not cover the host's name in DNS"}],
  ["cannot-prove-wildcard", "virtax.cluster.CannotProveWildcard", "invalid", "an ACME issuer proving over HTTP cannot get a certificate for a wildcard", {"hostname": "a.example.com"}, {"class": "invalid", "code": "cannot-prove-wildcard", "hostname": "a.example.com", "message": "an ACME issuer proving over HTTP cannot get a certificate for a wildcard"}],
  ["outside-zones", "virtax.cluster.OutsideZones", "invalid", "an issuer that proves over DNS can only get names in the cluster's zones", {"hostname": "a.example.com"}, {"class": "invalid", "code": "outside-zones", "hostname": "a.example.com", "message": "an issuer that proves over DNS can only get names in the cluster's zones"}],
  ["not-a-certificate", "virtax.cluster.NotACertificate", "invalid", "the secrets do not hold a certificate and the key that goes with it", {"certificate": {"store": "sto_1", "name": "certificate"}, "key": {"store": "sto_1", "name": "key"}}, {"class": "invalid", "code": "not-a-certificate", "certificate": {"store": "sto_1", "name": "certificate"}, "key": {"store": "sto_1", "name": "key"}, "message": "the secrets do not hold a certificate and the key that goes with it"}],
  ["not-issued", "virtax.cluster.NotIssued", "invalid", "only a certificate from an issuer can be got anew", {"certificate": "crt_1"}, {"class": "invalid", "code": "not-issued", "certificate": "crt_1", "message": "only a certificate from an issuer can be got anew"}],
  ["unneeded-certificate", "virtax.cluster.Unneeded", "invalid", "a host that passes TLS through has no certificate", {"host": "hst_1"}, {"class": "invalid", "code": "unneeded-certificate", "host": "hst_1", "message": "a host that passes TLS through has no certificate"}],
  ["over-most", "virtax.machine.OverMost", "invalid", "more than the machine can be grown to", {"most": {"cpus": 4, "memory": 4294967296}}, {"class": "invalid", "code": "over-most", "most": {"cpus": 4, "memory": 4294967296}, "message": "more than the machine can be grown to"}],
  ["other-registry", "virtax.machine.OtherRegistry", "invalid", "the credential is for another registry than the image's", {"credential": "rgc_1", "registry": "ghcr.io", "image": "docker.io/library/alpine:3"}, {"class": "invalid", "code": "other-registry", "credential": "rgc_1", "registry": "ghcr.io", "image": "docker.io/library/alpine:3", "message": "the credential is for another registry than the image's"}],
  ["not-a-span", "virtax.control.machine.NotASpan", "invalid", "the longest a machine may be held still is more than nothing", {"held_still_at_most": 5}, {"class": "invalid", "code": "not-a-span", "heldStillAtMost": 5, "message": "the longest a machine may be held still is more than nothing"}],
  ["not-in-addresses", "virtax.machine.NotInAddresses", "invalid", "the range is not within the addresses the cluster gives machines, or holds the gateway's address", {"range": "public", "addresses": "10.0.0.0/24"}, {"class": "invalid", "code": "not-in-addresses", "range": "public", "addresses": "10.0.0.0/24", "message": "the range is not within the addresses the cluster gives machines, or holds the gateway's address"}],
  ["not-of-the-network", "virtax.machine.NotOfTheNetwork", "invalid", "the address is not one of the network's range", {"address": "192.0.2.1", "range": "public"}, {"class": "invalid", "code": "not-of-the-network", "address": "192.0.2.1", "range": "public", "message": "the address is not one of the network's range"}],
  ["range-taken", "virtax.machine.RangeTaken", "conflict", "the range shares addresses with another network's range, or holds an address a net already has", {"range": "public", "network": "net_1", "address": "192.0.2.1"}, {"class": "conflict", "code": "range-taken", "range": "public", "network": "net_1", "address": "192.0.2.1", "message": "the range shares addresses with another network's range, or holds an address a net already has"}],
  ["no-room", "virtax.machine.NoRoom", "exhausted", "no worker has room for the machine", {}, {"class": "exhausted", "code": "no-room", "message": "no worker has room for the machine"}],
  ["no-free-port", "virtax.cluster.NoFreePort", "exhausted", "no port is free", {"address": "192.0.2.1"}, {"class": "exhausted", "code": "no-free-port", "address": "192.0.2.1", "message": "no port is free"}],
  ["unproven", "virtax.control.access.Unproven", "forbidden", "the call does not prove who is calling", {}, {"class": "forbidden", "code": "unproven", "message": "the call does not prove who is calling"}],
  ["needs-person", "virtax.control.access.NeedsPerson", "forbidden", "only a person who is signed in can do this, not an API key", {}, {"class": "forbidden", "code": "needs-person", "message": "only a person who is signed in can do this, not an API key"}],
  ["no-leader", "virtax.cluster.NoLeader", "unavailable", "no control node is leading right now", {}, {"class": "unavailable", "code": "no-leader", "message": "no control node is leading right now"}],
  ["not-settled", "virtax.control.machine.NotSettled", "unavailable", "the worker the machine moved to answers and cannot say yet whether it runs the machine", {"machine": "mch_1", "on": "worker-3"}, {"class": "unavailable", "code": "not-settled", "machine": "mch_1", "on": "worker-3", "message": "the worker the machine moved to answers and cannot say yet whether it runs the machine"}],
  ["no-provider", "virtax.control.access.NoProvider", "unavailable", "the configuration names no provider to sign in with", {}, {"class": "unavailable", "code": "no-provider", "message": "the configuration names no provider to sign in with"}],
];

test("every typed failure reads as exactly the object its type names, from the detail control sends", async () => {
  waitForLeaderUpTo(50);
  let answer: Failed | undefined;
  server = await fake({
    "Network.Get": () => {
      throw answer;
    },
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  for (const [code, name, cls, reason, wire, expected] of rows) {
    answer = new Failed(cls as never, reason, wire, name);
    const caught = await client.network.get("net_1").then(
      () => undefined,
      (error: unknown) => error,
    );
    expect([code, name, caught instanceof VirtaxError]).toEqual([code, name, true]);
    expect([code, name, (caught as VirtaxError).failure]).toEqual([code, name, expected]);
  }
}, 60_000);

test("the table has a row for every failure the SDK decodes as typed", () => {
  const madeHere = ["api-unreachable", "connection-lost", "certificate-refused", "timed-out", "outcome-unknown", "cancelled", "closed"];
  expect([...new Set(rows.map(([code]) => code))].sort()).toEqual([...known].filter((code) => !madeHere.includes(code)).sort());
});
