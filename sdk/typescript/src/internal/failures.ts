import type { Failure, FailureClass } from "../errors.js";
import { outward, type IdKind } from "./ids.js";

const renamed: Record<string, string> = {
  DiskHeld: "disk-held-by-point",
  Mismatch: "devices-do-not-line-up",
  NotDrained: "node-not-drained",
  NoInit: "no-init-inside",
  NotWorker: "not-a-worker",
  Unneeded: "unneeded-certificate",
};

const byReason: Record<string, string> = {
  "another net in the cluster has the address": "address-taken",
  "this is not a path: it is empty or has a zero byte in it": "bad-path",
  "a machine cannot lose the block it starts from": "boot-block-stays",
  "the path is in use, as a mount point is": "busy",
  "an ACME issuer proving over HTTP cannot get a certificate for a wildcard": "cannot-prove-wildcard",
  "the machine's state cannot be taken now": "cannot-save",
  "the volume cannot be served now": "cannot-serve",
  "the machine cannot be built on this worker": "cannot-start",
  "hosts still show the certificate": "certificate-in-use",
  "the two paths are on different file systems": "cross-device",
  "the machine's user may not do this here": "denied",
  "a frozen disk can be copied, and no machine can have it as a block": "disk-frozen",
  "a point still has the disk": "disk-held-by-point",
  "a machine has the disk as a block": "disk-in-use",
  "something is at this path already": "exists",
  "another host has this name in DNS": "host-name-taken",
  "something inside the machine listens there already": "in-use",
  "the disk under the file system failed": "io-error",
  "this is a directory": "is-directory",
  "the gateway has this key already": "key-twice",
  "a layer of memory has this name already": "layer-exists",
  "regions still have the layer under them": "layer-in-use",
  "the layer's pages are not all there yet": "layer-incomplete",
  "symlinks on the path lead in a circle": "loop",
  "the cluster made this record, and only the cluster changes it": "made-by-cluster",
  "the devices do not line up with the point the machine is to start from": "devices-do-not-line-up",
  "the machine has a block or a net of this name already": "name-in-use",
  "two devices of a machine have the same name": "name-twice",
  "only a person who is signed in can do this, not an API key": "needs-person",
  "machines still have nets on the network": "network-in-use",
  "the boot block is not one of the machine's blocks": "no-boot-block",
  "no port is free": "no-free-port",
  "nothing of virtax runs inside an efi machine": "no-init-inside",
  "no certificate and no issuer were given, and the configuration names no default issuer": "no-issuer",
  "no control node is leading right now": "no-leader",
  "the configuration names no provider to sign in with": "no-provider",
  "no worker has room for the machine": "no-room",
  "the file system is full": "no-space",
  "no such sign-in is under way; it may have taken too long": "no-such-attempt",
  "no machine on this worker has this address": "no-such-caller",
  "no such certificate": "no-such-certificate",
  "no such connection waits to be taken": "no-such-connection",
  "the machine has no block or net of this name": "no-such-device",
  "no such disk": "no-such-disk",
  "no such gateway": "no-such-gateway",
  "the configuration has no such guest service": "no-such-guest-service",
  "no such host": "no-such-host",
  "the configuration has no such host service": "no-such-host-service",
  "no such image": "no-such-image",
  "the configuration has no such issuer": "no-such-issuer",
  "no such API key": "no-such-key",
  "the gateway has no such key": "no-such-ssh-key",
  "no such layer of memory": "no-such-layer",
  "the machine's assets have no library of this name": "no-such-library",
  "no such machine": "no-such-machine",
  "no such network": "no-such-network",
  "no such node": "no-such-node",
  "no program is waiting with this code; it may have taken too long": "no-such-pairing",
  "no such point": "no-such-point",
  "no such public port": "no-such-port",
  "no such range": "no-such-range",
  "the zone has no such record": "no-such-record",
  "no such region": "no-such-region",
  "no such secret": "no-such-secret",
  "the machine has no such guest service": "no-such-service",
  "no such secret store": "no-such-store",
  "the machine has no such user": "no-such-user",
  "no such volume": "no-such-volume",
  "no such zone": "no-such-zone",
  "a net of the machine was given no tap": "no-tap",
  "the secrets do not hold a certificate and the key that goes with it": "not-a-certificate",
  "this is not a public key in OpenSSH's form": "not-a-key",
  "the file of this name is not a library this root can load": "not-a-library",
  "the certificate does not cover the host's name in DNS": "not-covered",
  "a part of the path is not a directory": "not-directory",
  "the worker still has machines on it": "node-not-drained",
  "the directory is not empty": "not-empty",
  "the range's addresses are for hosts, and none of their ports is given out": "not-for-ports",
  "nothing is at this path": "not-found",
  "a machine made from a point takes its kind, its size and what it runs from the point": "not-from-point",
  "the address is not one of the range's": "not-in-range",
  "the name is not in the zone": "not-in-zone",
  "only a certificate from an issuer can be got anew": "not-issued",
  "it is still being made": "not-ready",
  "only a regular file can be read or written this way": "not-regular",
  "only a shared layer can be written out": "not-shared",
  "a disk can be made larger, never smaller": "not-smaller",
  "the node is not a worker": "not-a-worker",
  "an efi machine runs nothing of virtax's, so it takes no command, variables, secrets or guest services": "nothing-inside",
  "nothing listens there inside the machine": "nothing-listens",
  "no command was given, and the boot disk was not made from an image that says what to run": "nothing-to-run",
  "this vmm already has a machine": "occupied",
  "an issuer that proves over DNS can only get names in the cluster's zones": "outside-zones",
  "a name, a label or a tag is longer than it may be, or there are too many": "over-limit",
  "more than the machine can be grown to": "over-most",
  "the pool has no free segment": "pool-full",
  "the port is taken": "port-taken",
  "the file system cannot be written": "read-only",
  "the provider's answer does not vouch for anyone": "refused",
  "a vmm still has the memory the region is part of": "region-in-use",
  "something still refers to the secret": "secret-in-use",
  "fewer or more bytes arrived than the write said it would send": "size-mismatch",
  "something still refers to a secret in the store": "store-in-use",
  "a name on the path is too long": "too-long",
  "the caller cannot be told apart from other programs on the worker": "unknown-caller",
  "a host that passes TLS through has no certificate": "unneeded-certificate",
  "this vmm has no machine": "unoccupied",
  "the call does not prove who is calling": "unproven",
  "the machine's worker, or init in the machine, does not answer": "unreachable",
  "what the machine was handed to start from does not match the way it boots": "wrong-fittings",
  "the machine cannot do this in the phase it is in": "wrong-phase",
  "hosts or certificates still use names in the zone": "zone-in-use",
  "another zone already covers this name, or a name under it": "zone-taken",
};

const known = new Set([
  "no-such-network",
  "no-such-disk",
  "no-such-machine",
  "no-such-point",
  "no-such-node",
  "no-such-range",
  "no-such-port",
  "no-such-device",
  "no-such-host",
  "no-such-zone",
  "no-such-record",
  "no-such-issuer",
  "no-such-certificate",
  "no-such-store",
  "no-such-key",
  "no-such-pairing",
  "no-such-secret",
  "network-in-use",
  "disk-in-use",
  "disk-frozen",
  "disk-held-by-point",
  "not-ready",
  "wrong-phase",
  "devices-do-not-line-up",
  "node-not-drained",
  "address-taken",
  "port-taken",
  "host-name-taken",
  "zone-taken",
  "made-by-cluster",
  "zone-in-use",
  "certificate-in-use",
  "secret-in-use",
  "store-in-use",
  "no-init-inside",
  "name-twice",
  "not-a-worker",
  "not-in-range",
  "not-for-ports",
  "not-in-zone",
  "no-issuer",
  "not-covered",
  "cannot-prove-wildcard",
  "outside-zones",
  "not-a-certificate",
  "not-issued",
  "unneeded-certificate",
  "over-most",
  "no-room",
  "no-free-port",
  "unproven",
  "needs-person",
  "no-leader",
  "no-provider",
]);

const idFields: Record<string, IdKind> = {
  network: "network",
  disk: "disk",
  machine: "machine",
  point: "point",
  host: "host",
  zone: "zone",
  certificate: "certificate",
  store: "store",
  gateway: "gateway",
};

export function kebab(name: string): string {
  return name.replace(/([a-z0-9])([A-Z])/g, "$1-$2").replace(/([A-Z])([A-Z][a-z])/g, "$1-$2").toLowerCase();
}

export function enumWord(value: unknown): string {
  if (typeof value !== "string") return String(value);
  const words = value.toLowerCase().split("_");
  return words.slice(1).join("-") || words.join("-");
}

function fieldsOf(raw: Record<string, unknown>, code: string): Record<string, unknown> {
  const fields: Record<string, unknown> = {};
  for (const [name, value] of Object.entries(raw)) {
    if (name === "secret" && typeof value === "object" && value !== null) {
      const ref = value as { store?: string; name?: string };
      if (ref.store) fields["store"] = outward("store", ref.store);
      if (ref.name !== undefined) fields["name"] = ref.name;
    } else if (name === "phase") {
      fields[name] = enumWord(value);
    } else if (name === "key" && typeof value === "string") {
      fields[name] = outward(code === "no-such-key" ? "key" : "sshKey", value);
    } else if (name === "path" && (value instanceof Uint8Array || Array.isArray(value))) {
      fields[name] = new TextDecoder().decode(Uint8Array.from(value as ArrayLike<number>));
    } else if (name === "port" && typeof value === "string") {
      fields[name] = outward("port", value);
    } else if (idFields[name] && typeof value === "string" && value !== "") {
      fields[name] = outward(idFields[name], value);
    } else if (value !== "" && value !== null && value !== undefined) {
      fields[name] = value;
    }
  }
  return fields;
}

export interface Detail {
  readonly type?: string;
  readonly fields: Record<string, unknown>;
}

function slug(reason: string): string {
  return reason.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
}

export function failure(cls: FailureClass, message: string, detail: Detail | undefined): Failure {
  const name = detail?.type?.slice(detail.type.lastIndexOf(".") + 1);
  const code =
    name !== undefined
      ? renamed[name] ?? (name === "NoSuchSshKey" ? "no-such-ssh-key" : kebab(name))
      : byReason[message] ?? (message === "" ? (cls === "unavailable" ? "unreachable" : cls) : slug(message));
  const fields = detail === undefined ? {} : fieldsOf(detail.fields, code);
  return (known.has(code) ? { ...fields, class: cls, code, message } : { ...fields, class: cls, code, proposed: true, message }) as Failure;
}
