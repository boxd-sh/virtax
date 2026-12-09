import type { Described, MachineId, Matching, NetworkId, Ref, Update } from "./common.js";

export interface Network extends Described {
  readonly id: NetworkId;
  /** The addresses its nets are given, as an IPv4 block, when it was made with a range of its own; otherwise each net is given one of the cluster's addresses. */
  readonly range?: string;
}

export interface Rule {
  readonly action: "allow" | "deny";
  readonly to: string;
  readonly protocol?: "tcp" | "udp" | "icmp";
  readonly ports?: readonly (number | { readonly from: number; readonly to: number })[];
}

export type Egress = boolean | readonly Rule[];

export interface Networks {
  /** A new network. With `range`, such as `10.70.4.0/24`, its nets are given addresses from that block, which lies within the addresses the cluster gives machines and shares none with another network's range. */
  create(options?: { range?: string } & Described): Promise<Network>;
  get(network: Ref<Network>): Promise<Network>;
  list(options?: Matching): Promise<Network[]>;
  update: Update<Network>;
  members(network: Ref<Network>): Promise<{ machine: MachineId; net: string; ip: string; mac: string }[]>;
  remove(network: Ref<Network>): Promise<void>;
}
