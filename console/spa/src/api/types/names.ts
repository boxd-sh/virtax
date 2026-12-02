import type { Seconds } from "./cluster";
import type { CertificateId } from "./certificates";
import type { Conflict, Invalid, Missing } from "./failures";
import type { AddressBlock, OutsideAddress, PortNumber } from "./ingress";
import type { MachineId } from "./machine";
import type { Described, Made } from "./model";

export type HostId = string;
export type ZoneId = string;
export type DnsName = string;
export type HostName = string;

export type Mode = "http" | "tls" | "pass";

export type HostTarget = { machine: MachineId; port: PortNumber };

export type Host = {
  id: HostId;
  hostname: HostName;
  mode: Mode;
  to?: HostTarget;
  certificate?: CertificateId;
  from?: AddressBlock[];
  proxyProtocol?: boolean;
  dns: { by: "cluster"; zone: ZoneId } | { by: "owner"; addresses: OutsideAddress[] };
  resolves: boolean;
  ready: boolean;
} & Described & Made;

export type NoSuchHost = Missing<"no such host", { host: HostId }>;
export type HostNameTaken = Conflict<"another host has this name in DNS", { hostname: HostName }>;
export type Unneeded = Invalid<"a host that passes TLS through has no certificate", { host?: HostId }>;

export type RecordKind = "a" | "aaaa" | "cname" | "txt" | "mx" | "caa";

export type DnsRecord = {
  name: DnsName;
  kind: RecordKind;
  values: string[];
  ttl: Seconds;
  by: "cluster" | "caller";
};

export type Zone = {
  id: ZoneId;
  domain: DnsName;
  nameServers: DnsName[];
  delegated: boolean;
  records: DnsRecord[];
} & Described & Made;

export type NoSuchZone = Missing<"no such zone", { zone: ZoneId }>;
export type NoSuchRecord = Missing<"the zone has no such record", { name: DnsName; kind: RecordKind }>;
export type ZoneTaken = Conflict<"another zone already covers this name, or a name under it", { zone: ZoneId }>;
export type NotInZone = Invalid<"the name is not in the zone", { name: DnsName; zone: ZoneId }>;
export type MadeByCluster = Conflict<"the cluster made this record, and only the cluster changes it", { name: DnsName; kind: RecordKind }>;
export type ZoneInUse = Conflict<"hosts or certificates still use names in the zone", { zone: ZoneId }>;
