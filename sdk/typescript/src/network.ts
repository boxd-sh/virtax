import type { Described, MachineId, Matching, NetworkId, Ref, Update } from "./common.js";

export interface Network extends Described {
  readonly id: NetworkId;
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
  create(options?: { range?: string } & Described): Promise<Network>;
  get(network: NetworkId): Promise<Network>;
  list(options?: Matching): Promise<Network[]>;
  update: Update<Network>;
  members(network: Ref<Network>): Promise<{ machine: MachineId; net: string; ip: string; mac: string }[]>;
  remove(network: Ref<Network>): Promise<void>;
}
