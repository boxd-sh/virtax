import { notInApi } from "./internal/wire.js";
import type { Cancel, Json, MachineId, Ref, ServiceName } from "./common.js";
import type { SecretRef, SecretStore } from "./secret.js";
import type { Machine } from "./machine.js";

export type Hook = "before-capture" | "after-start-from-point" | "after-wake";

export interface GuestService {
  readonly name: ServiceName;
  readonly hooks: readonly Hook[];
  readonly image: string;
  readonly command: readonly string[];
  readonly keeps?: string;
}

export interface GuestServiceContract {
  init(request: { config: Json; machine: MachineId; why: "started" | "config-changed" }): Promise<void>;
  hook(request: { moment: Hook }): Promise<void>;
}

export interface GuestServices {
  get(name: ServiceName): Promise<GuestService>;
  list(): Promise<GuestService[]>;
}

export interface GuestChannel {
  readonly machine: MachineId;
  readonly service: ServiceName;
  unary(method: string, request: Uint8Array, options?: Cancel): Promise<Uint8Array>;
  stream(method: string, options?: Cancel): Promise<{
    readonly answers: AsyncIterable<Uint8Array>;
    send(request: Uint8Array): Promise<void>;
    end(): Promise<void>;
  }>;
  as<Typed>(make: (channel: GuestChannel) => Typed): Typed;
}

export interface HostService {
  readonly name: ServiceName;
  readonly address: string;
  readonly image: string;
  readonly command?: readonly string[];
  readonly args?: readonly string[];
  readonly config?: Json;
  readonly env?: Readonly<Record<string, string | SecretRef>>;
  readonly envFrom?: readonly Ref<SecretStore>[];
}

export interface HostServices {
  get(name: ServiceName): Promise<HostService>;
  list(): Promise<HostService[]>;
}

export interface HostServiceRuntime {
  whoIs(address: string): Promise<Machine | undefined>;
  service(machine: MachineId, service: ServiceName): GuestChannel;
}

export async function hostServiceRuntime(): Promise<HostServiceRuntime> {
  throw notInApi("hostServiceRuntime");
}
