import type { CertificateId, Described, HostId, MachineId, Matching, NodeName, PortId, Ref, Update, ZoneId } from "./common.js";
import type { Machine } from "./machine.js";
import type { Certificate, IssuerName } from "./tls.js";

export type RangeName = string;

export interface PublicRange {
  readonly name: RangeName;
  readonly use: "ports" | "hosts";
  readonly blocks: readonly string[];
  readonly held: readonly { readonly address: string; readonly by: NodeName }[];
}

export interface Ranges {
  get(range: RangeName): Promise<PublicRange>;
  list(): Promise<PublicRange[]>;
}

export interface Target {
  readonly machine: MachineId;
  readonly net: string;
  readonly port: number;
}

export interface PublicPort extends Described {
  readonly id: PortId;
  readonly range: RangeName;
  readonly address: string;
  readonly port: number;
  readonly protocol: "tcp" | "udp";
  readonly to?: Target;
  readonly from?: readonly string[];
}

export interface Ports {
  allocate(
    options: {
      range: RangeName;
      protocol: "tcp" | "udp";
      address?: string;
      port?: number | { from: number; to: number };
      to?: { machine: Ref<Machine>; net: string; port: number };
      from?: readonly string[];
    } & Described,
  ): Promise<PublicPort>;
  get(port: PortId): Promise<PublicPort>;
  list(options?: { range?: RangeName; machine?: MachineId } & Matching): Promise<PublicPort[]>;
  update: Update<PublicPort>;
  point(port: Ref<PublicPort>, to: { machine: Ref<Machine>; net: string; port: number } | undefined): Promise<PublicPort>;
  allow(port: Ref<PublicPort>, from: readonly string[] | undefined): Promise<PublicPort>;
  release(port: Ref<PublicPort>): Promise<void>;
}

export type HostMode = "http" | "tls" | "pass";

export interface Host extends Described {
  readonly id: HostId;
  readonly hostname: string;
  readonly mode: HostMode;
  readonly to: { readonly machine: MachineId; readonly port: number };
  readonly certificate?: CertificateId;
  readonly from?: readonly string[];
  readonly proxyProtocol?: boolean;
  readonly dns: { readonly by: "cluster"; readonly zone: ZoneId } | { readonly by: "owner"; readonly addresses: readonly string[] };
  readonly ready: boolean;
  readonly wakes?: boolean;
}

export interface Hosts {
  create(
    options: {
      hostname: string;
      mode?: HostMode;
      to: { machine: Ref<Machine>; port: number };
      certificate?: Ref<Certificate> | { issuer: IssuerName };
      from?: readonly string[];
      proxyProtocol?: boolean;
      wakes?: boolean;
    } & Described,
  ): Promise<Host>;
  get(host: HostId): Promise<Host>;
  list(options?: { machine?: MachineId; certificate?: CertificateId } & Matching): Promise<Host[]>;
  update: Update<Host>;
  point(host: Ref<Host>, to: { machine: Ref<Machine>; port: number }): Promise<Host>;
  certify(host: Ref<Host>, certificate: Ref<Certificate> | { issuer: IssuerName }): Promise<Host>;
  allow(host: Ref<Host>, from: readonly string[] | undefined): Promise<Host>;
  proxyProtocol(host: Ref<Host>, on: boolean): Promise<Host>;
  ready(host: Ref<Host>): Promise<Host>;
  remove(host: Ref<Host>): Promise<void>;
}
