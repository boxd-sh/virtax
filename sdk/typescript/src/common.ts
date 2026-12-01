import { checked, kindOf } from "./internal/ids.js";



export type NetworkId = `net_${string}`;
export type DiskId = `dsk_${string}`;
export type MachineId = `mch_${string}`;
export type PointId = `pnt_${string}`;
export type PortId = `prt_${string}`;
export type HostId = `hst_${string}`;
export type GatewayId = `gtw_${string}`;
export type SshKeyId = `shk_${string}`;
export type PluginId = `plg_${string}`;
export type CertificateId = `crt_${string}`;
export type ZoneId = `zon_${string}`;
export type StoreId = `sto_${string}`;
export type KeyId = `key_${string}`;

export type AnyId =
  | NetworkId
  | DiskId
  | MachineId
  | PointId
  | PortId
  | HostId
  | GatewayId
  | SshKeyId
  | PluginId
  | CertificateId
  | ZoneId
  | StoreId
  | KeyId;

export const id: {
  network(value: string): NetworkId;
  disk(value: string): DiskId;
  machine(value: string): MachineId;
  point(value: string): PointId;
  port(value: string): PortId;
  host(value: string): HostId;
  gateway(value: string): GatewayId;
  sshKey(value: string): SshKeyId;
  plugin(value: string): PluginId;
  certificate(value: string): CertificateId;
  zone(value: string): ZoneId;
  store(value: string): StoreId;
  key(value: string): KeyId;
  kind(value: string): "network" | "disk" | "machine" | "point" | "range" | "address" | "forward" | "host" | "plugin" | "issuer" | "certificate" | "zone" | "store" | undefined;
} = {
  network: (value) => checked("network", value),
  disk: (value) => checked("disk", value),
  machine: (value) => checked("machine", value),
  point: (value) => checked("point", value),
  port: (value) => checked("port", value),
  host: (value) => checked("host", value),
  gateway: (value) => checked("gateway", value),
  sshKey: (value) => checked("sshKey", value),
  plugin: (value) => checked("plugin", value),
  certificate: (value) => checked("certificate", value),
  zone: (value) => checked("zone", value),
  store: (value) => checked("store", value),
  key: (value) => checked("key", value),
  kind(value) {
    const kind = kindOf(value);
    switch (kind) {
      case "network":
      case "disk":
      case "machine":
      case "point":
      case "host":
      case "plugin":
      case "certificate":
      case "zone":
      case "store":
        return kind;
      default:
        return undefined;
    }
  },
};

export type NodeName = string;
export type ServiceName = string;
export type SecretName = string;

export type Json = string | number | boolean | null | readonly Json[] | { readonly [key: string]: Json };

export type Ref<Thing extends { id: unknown }> = Thing | Thing["id"];

export interface Described {
  readonly name?: string | undefined;
  readonly labels?: Readonly<Record<string, string>> | undefined;
  readonly tags?: readonly string[] | undefined;
}

export interface Matching {
  name?: string;
  labels?: Readonly<Record<string, string>>;
  tags?: readonly string[];
}

export type Update<Thing extends { id: unknown }> = (thing: Ref<Thing>, described: Described) => Promise<Thing>;

export type Bytes = number;
export const MiB = (n: number): Bytes => n * 1024 ** 2;
export const GiB = (n: number): Bytes => n * 1024 ** 3;

export type Seconds = number;
export type Milliseconds = number;

export interface Duplex {
  readonly output: AsyncIterable<Uint8Array>;
  write(bytes: Uint8Array | string): Promise<void>;
  end(): Promise<void>;
  close(): Promise<void>;
}

export interface Cancel {
  signal?: AbortSignal;
}
