import type { Bytes, Cancel, Described, DiskId, Duplex, HostId, Json, MachineId, Matching, Milliseconds, NetworkId, NodeName, PortId, Ref, Seconds, ServiceName, Update } from "./common.js";
import type { Disk } from "./disk.js";
import type { EfiImage, EfiResume, OciImage, OciResume } from "./image.js";
import type { Egress, Network } from "./network.js";
import type { EfiPoint, OciPoint, Point } from "./point.js";
import type { SecretRef, SecretStore } from "./secret.js";
import type { MachineFs } from "./fs.js";
import type { GuestChannel } from "./services.js";

export interface BlockDevice {
  readonly kind: "block";
  readonly name: string;
  readonly disk: DiskId;
  readonly mountAt?: string;
}

export interface NetDevice {
  readonly kind: "net";
  readonly name: string;
  readonly network: NetworkId;
  readonly ip?: string;
  readonly egress?: Egress;
}

export type Device = BlockDevice | NetDevice;

export interface BlockState {
  readonly kind: "block";
  readonly name: string;
  readonly disk: DiskId;
  readonly size: Bytes;
  readonly boot: boolean;
  readonly mountAt?: string;
  readonly io?: { readonly read: Bytes; readonly written: Bytes };
}

export interface NetState {
  readonly kind: "net";
  readonly name: string;
  readonly network: NetworkId;
  readonly ip: string;
  readonly mac: string;
  readonly egress: Egress;
  readonly public: readonly ({ port: PortId } | { host: HostId })[];
  readonly traffic?: { readonly received: Bytes; readonly sent: Bytes };
}

export type DeviceState = BlockState | NetState;

export type Kind = "oci" | "efi";

export interface Run {
  command?: readonly string[];
  args?: readonly string[];
  workdir?: string;
  user?: string;
  whenItEnds?: "stop" | "restart" | "restart-on-failure";
}

export interface Environment {
  env?: Readonly<Record<string, string | SecretRef>>;
  envFrom?: readonly Ref<SecretStore>[];
  files?: readonly { readonly path: string; readonly secret: SecretRef; readonly mode?: number; readonly user?: string }[];
}

export interface UsesService {
  readonly service: ServiceName;
  readonly config?: Json;
}

export interface Idle {
  pauseAfter?: Seconds;
  hibernateAfter?: Seconds;
  wakeOnConnection?: boolean;
}

export type Phase = "stopped" | "running" | "paused" | "hibernated";

export interface Shape {
  readonly kind: Kind;
  readonly cpus: number;
  readonly memory: Bytes;
  readonly most?: { readonly cpus: number; readonly memory: Bytes };
  readonly devices: readonly Device[];
}

interface MachineCommon extends Described {
  readonly id: MachineId;
  readonly shape: Shape;
  readonly cpus: number;
  readonly memory: Bytes;
  readonly devices: readonly DeviceState[];
  readonly on: NodeName;
  readonly phase: Phase;
  readonly wanted: Phase;
  readonly idle?: Idle;
}

export interface OciMachine extends MachineCommon {
  readonly kind: "oci";
  readonly command: readonly string[];
  readonly args: readonly string[];
  readonly workdir?: string;
  readonly user?: string;
  readonly env: Readonly<Record<string, string | SecretRef>>;
  readonly services: readonly UsesService[];
  readonly ended?: { readonly code: number } | { readonly signal: string };
}

export interface EfiMachine extends MachineCommon {
  readonly kind: "efi";
}

export type Machine = OciMachine | EfiMachine;

interface CreateCommon extends Described {
  devices?: readonly Device[];
  on?: NodeName;
  idle?: Idle;
}

interface Size {
  cpus: number;
  memory: Bytes;
  most?: { cpus: number; memory: Bytes };
}

export interface CreateOci extends CreateCommon, Size, Run, Environment {
  from: OciImage;
  services?: readonly UsesService[];
}

export interface CreateEfi extends CreateCommon, Size {
  from: EfiImage;
}

export interface CreateResumed<From extends OciResume | EfiResume> extends CreateCommon {
  from: From;
}

export type CreateMachine = CreateOci | CreateEfi | CreateResumed<OciResume> | CreateResumed<EfiResume>;

export interface Process extends Duplex {
  readonly errors: AsyncIterable<Uint8Array>;
  resize(size: { columns: number; rows: number }): Promise<void>;
  signal(signal: "INT" | "TERM" | "KILL" | "HUP"): Promise<void>;
  readonly exit: Promise<{ code: number } | { signal: string }>;
}

export interface ExecOptions extends Cancel {
  cwd?: string;
  env?: Readonly<Record<string, string>>;
  user?: string;
  terminal?: { columns: number; rows: number };
  timeout?: Seconds;
}

export interface MoveProgress {
  readonly machine: MachineId;
  readonly from: NodeName;
  readonly to: NodeName;
  readonly step: "preparing" | "copying-memory" | "switching-over" | "done" | "failed";
  readonly remaining?: Bytes;
  readonly heldStill?: Milliseconds;
}

type Inside = OciMachine | MachineId;

export interface DeviceBuilders {
  block(options: { disk: Ref<Disk>; name?: string; mountAt?: string }): BlockDevice;
  net(options: { network: Ref<Network>; name?: string; ip?: string; egress?: Egress }): NetDevice;
}

export interface Machines {
  readonly device: DeviceBuilders;

  create(options: CreateResumed<OciResume>): Promise<OciMachine>;
  create(options: CreateResumed<EfiResume>): Promise<EfiMachine>;
  create(options: CreateEfi): Promise<EfiMachine>;
  create(options: CreateOci): Promise<OciMachine>;

  get(machine: MachineId): Promise<Machine>;
  list(options?: { on?: NodeName; phase?: Phase; kind?: Kind; network?: NetworkId; disk?: DiskId } & Matching): Promise<Machine[]>;
  update: Update<Machine>;
  watch(machine: Ref<Machine>, options?: Cancel): AsyncIterable<Machine>;
  net(machine: Ref<Machine>, name: string): Promise<NetState>;
  block(machine: Ref<Machine>, name: string): Promise<BlockState>;
  remove(machine: Ref<Machine>): Promise<void>;

  start(machine: Ref<Machine>): Promise<Machine>;
  stop(machine: Ref<Machine>, options?: { force?: boolean; grace?: Seconds }): Promise<Machine>;
  restart(machine: Ref<Machine>, options?: { force?: boolean; grace?: Seconds }): Promise<Machine>;

  pause(machine: Ref<Machine>): Promise<Machine>;
  resume(machine: Ref<Machine>): Promise<Machine>;

  hibernate(machine: Ref<Machine>): Promise<Machine>;
  wake(machine: Ref<Machine>): Promise<Machine>;

  setIdle(machine: Ref<Machine>, idle: Idle): Promise<Machine>;

  capture(machine: OciMachine, options?: Described): Promise<OciPoint>;
  capture(machine: EfiMachine, options?: Described): Promise<EfiPoint>;
  capture(machine: Machine | MachineId, options?: Described): Promise<Point>;

  move(machine: Ref<Machine>, options?: { to?: NodeName; heldStillAtMost?: Milliseconds } & Cancel): Promise<Machine>;
  moving(machine: Ref<Machine>, options?: Cancel): AsyncIterable<MoveProgress>;

  addDevice(machine: Ref<Machine>, device: Device): Promise<Machine>;
  removeDevice(machine: Ref<Machine>, name: string): Promise<Machine>;
  addCpu(machine: Ref<Machine>, count?: number): Promise<Machine>;
  addMemory(machine: Ref<Machine>, amount: Bytes): Promise<Machine>;
  removeCpu(machine: Ref<Machine>, count?: number): Promise<Machine>;
  removeMemory(machine: Ref<Machine>, amount: Bytes): Promise<Machine>;

  setEgress(machine: Ref<Machine>, net: string, egress: Egress): Promise<Machine>;

  console(machine: Ref<Machine>, options?: Cancel): Promise<Duplex>;

  setEnvironment(machine: Inside, environment: Environment): Promise<OciMachine>;
  setEnv(machine: Inside, name: string, value: string | SecretRef | undefined): Promise<OciMachine>;

  addService(machine: Inside, service: UsesService): Promise<OciMachine>;
  configureService(machine: Inside, service: ServiceName, config: Json): Promise<OciMachine>;
  removeService(machine: Inside, service: ServiceName): Promise<OciMachine>;
  service(machine: Inside, service: ServiceName): GuestChannel;

  exec(
    machine: Inside,
    command: readonly string[],
    options?: ExecOptions & { input?: Uint8Array | string },
  ): Promise<{ code: number; output: Uint8Array; errors: Uint8Array }>;
  spawn(machine: Inside, command: readonly string[], options?: ExecOptions): Promise<Process>;
  connect(machine: Inside, options?: { shell?: string; user?: string; terminal?: { columns: number; rows: number } } & Cancel): Promise<Process>;
  tunnel(machine: Inside, port: number, options?: Cancel): Promise<Duplex>;

  readonly fs: MachineFs;

  logs(machine: Inside, options?: { follow?: boolean; tail?: number } & Cancel): AsyncIterable<{ at: Date; stream: "output" | "errors"; line: string }>;
}
