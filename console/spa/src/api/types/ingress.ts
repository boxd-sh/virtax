import type { NodeName } from "./cluster";
import type { Conflict, Exhausted, Invalid, Missing } from "./failures";
import type { MachineId, NetName } from "./machine";
import type { Described, Made } from "./model";
import type { DnsName } from "./names";

export type OutsideAddress = string;
export type AddressBlock = string;

export type RangeName = string;
export type PortId = string;
export type Protocol = "tcp" | "udp";
export type PortNumber = number;
export type Ports = { from: PortNumber; to: PortNumber };

export type RangeUse = "ports" | "hosts";

export type RangeConfig = { name: RangeName; use: RangeUse; blocks: AddressBlock[]; only?: Ports[] };

export type IngressConfig = {
  addresses: AddressBlock[];
  dns?: { address: OutsideAddress; name: DnsName };
};

export type Range = RangeConfig & {
  held: { address: OutsideAddress; by: NodeName }[];
};

export type Target = { machine: MachineId; net: NetName; port: PortNumber };

export type PublicPort = {
  id: PortId;
  range: RangeName;
  address: OutsideAddress;
  port: PortNumber;
  protocol: Protocol;
  to?: Target;
  from?: AddressBlock[];
} & Described & Made;

export type NoSuchRange = Missing<"no such range", { range: RangeName }>;
export type NoIngressNode = Missing<"the cluster has no ingress node: no outside address carries a public port, a gateway or a host", {}>;
export type NoSuchPort = Missing<"no such public port", { port: PortId }>;
export type NotInRange = Invalid<"the address is not one of the range's", { address: OutsideAddress }>;
export type NotForPorts = Invalid<"the range's addresses are for hosts, and none of their ports is given out", { range: RangeName }>;
export type PortNotGiven = Invalid<"the range never gives out this port", { range: RangeName; port: PortNumber }>;
export type NotGiven = Invalid<`the request leaves out ${string}`, { field: string }>;
export type NotABlock = Invalid<"this is not a block of addresses", { block: AddressBlock }>;
export type NotAPort = Invalid<"this is not a port, or not a span of ports", { port?: number; ports?: { from: number; to: number } }>;
export type PortTaken = Conflict<"the port is taken", { port: PortNumber; address?: OutsideAddress }>;
export type NoFreePort = Exhausted<"no port is free", { address?: OutsideAddress }>;
