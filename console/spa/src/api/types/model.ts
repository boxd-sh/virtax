import type { Conflict, Exhausted, Invalid, Missing, Rfc3339 } from "./failures";
import type { NodeName } from "./cluster";
import type { AddressBlock, PortNumber, Ports } from "./ingress";
import type { ImageName } from "./images";
import type { BlockName, Bytes, MachineAddress, MachineId, NetName, VolumeName } from "./machine";
import type { Json, ServiceName } from "./services";

export type Labels = Record<string, string>;

export type Described = {
  name?: string;
  labels?: Labels;
  tags?: string[];
};

export type Made = { made: Rfc3339 };

export type Matching = { name?: string; labels?: Labels; tags?: string[] };

export const limits = { name: 128, labels: 64, key: 63, value: 255, tags: 64, tag: 63 } as const;

export type OverLimit = Invalid<"a name, a label or a tag is longer than it may be, or there are too many of something", { what: "name" | "labels" | "key" | "value" | "tags" | "tag" | "names" }>;

export type NetworkId = string;
export type DiskId = VolumeName;
export type PointId = string;

export type Network = { id: NetworkId } & Described & Made;

export type ImageSays = {
  image: ImageName;
  command: string[];
  args: string[];
  env: Record<string, string>;
  workdir?: string;
  user?: string;
  stopSignal?: string;
};

export type Disk = {
  id: DiskId;
  size: Bytes;
  ready: boolean;
  frozen: boolean;
  says?: ImageSays;
  failed?: string;
  doubtful?: string;
} & Described & Made;

export type Kind = "oci" | "efi";

export type Rule = {
  action: "allow" | "deny";
  to: AddressBlock;
  protocol?: "tcp" | "udp" | "icmp";
  ports?: (PortNumber | Ports)[];
};

export type Egress = boolean | Rule[];

export type BlockDevice = {
  kind: "block";
  name: BlockName;
  disk: DiskId;
  mountAt?: string;
};

export type NetDevice = {
  kind: "net";
  name: NetName;
  network: NetworkId;
  address?: MachineAddress;
  egress?: Egress;
  names?: InternalName[];
};

export type InternalName = string;

export type Device = BlockDevice | NetDevice;

export const bootBlock = "boot";

export type Size = {
  cpus: number;
  memory: Bytes;
  most?: { cpus: number; memory: Bytes };
};

export type Shape = Size & {
  kind: Kind;
  devices: Device[];
};

export type Run = {
  command?: string[];
  args?: string[];
  workdir?: string;
  user?: string;
  stopSignal?: string;
  whenItEnds?: "stop" | "restart" | "restart-on-failure";
};

export type StoreId = string;
export type SecretName = string;
export type SecretRef = { store: StoreId; name: SecretName };

export type Environment = {
  env?: Record<string, string | SecretRef>;
  envFrom?: StoreId[];
  files?: { path: string; secret: SecretRef; mode?: number; user?: string }[];
};

export type UsesService = { service: ServiceName; config?: Json };

export type Inside = Run & Environment & { services?: UsesService[] };


export type Start =
  | ({ from: { kind: "oci"; disk: DiskId } } & Size & Inside)
  | ({ from: { kind: "efi"; disk: DiskId } } & Size)
  | { from: { point: PointId; disk: DiskId } };

export type Point = {
  id: PointId;
  of: MachineId;
  shape: Shape;
  disks: { name: BlockName; disk: DiskId }[];
  ready: boolean;
  failed?: string;
  doubtful?: string;
} & Described & Made;

export type NoSuchNetwork = Missing<"no such network", { network: NetworkId }>;
export type NoSuchDisk = Missing<"no such disk", { disk: DiskId }>;
export type NoSuchPoint = Missing<"no such point", { point: PointId }>;
export type NetworkInUse = Conflict<"machines still have nets on the network", { network: NetworkId }>;
export type DiskInUse = Conflict<"a machine has the disk as a block", { disk: DiskId; machine: MachineId }>;
export type DiskNotLetGo = Conflict<"another worker has not let the disk go yet", { disk: DiskId; worker: NodeName }>;
export type DiskNotWhole = Conflict<
  "the disk was let go by a move that did not finish, and its newest writes were never made whole in the pool",
  { disk: DiskId; worker?: NodeName }
>;
export type DiskFrozen = Conflict<"a frozen disk can be copied, and no machine can have it as a block", { disk: DiskId }>;
export type DiskHeld = Conflict<"a point still has the disk", { disk: DiskId; point: PointId }>;
export type NotReady = Conflict<"it is still being made", { disk: DiskId } | { point: PointId }>;
export type NameTwice = Invalid<"two devices of a machine have the same name", { name: BlockName | NetName }>;
export type NothingToRun = Invalid<"no command was given, and the boot disk was not made from an image that says what to run", { disk: DiskId }>;
export type NotSmaller = Invalid<"a disk can be made larger, never smaller", { size: Bytes }>;
export type Mismatch = Conflict<"the devices do not line up with the point the machine is to start from", { device: BlockName | NetName }>;
export type AddressTaken = Conflict<"another net in the cluster has the address", { address: MachineAddress }>;
export type NotOfTheNetwork = Invalid<"the address is not one of the network's range", { address: MachineAddress; range: AddressBlock }>;
export type NoInit = Conflict<"nothing of virtax runs inside an efi machine", { machine: MachineId }>;
export type RuleNotRead = Invalid<"a part of a rule cannot be read", { rule: number; what: "action" | "to" | "protocol" | "ports" }>;
export type NeverReady = Conflict<"the disk could not be made, and never becomes ready", { disk: DiskId; why: string }>;
export type NoAddressFree = Exhausted<"no address of the machines' block is free", { block: AddressBlock }>;
export type NoRoom = Exhausted<"no worker has room for the machine">;

export type SecretStore = {
  id: StoreId;
  secrets: SecretName[];
} & Described & Made;

export type NoSuchStore = Missing<"no such secret store", { store: StoreId }>;
export type NoSuchSecret = Missing<"no such secret", { secret: SecretRef }>;

export type CredentialId = string;
export type RegistryName = string;

export type RegistryCredential = {
  id: CredentialId;
  registry: RegistryName;
  username: string;
  secret?: SecretRef;
  made: Rfc3339;
} & Described;

export type NoSuchCredential = Missing<"no such registry credential", { credential: CredentialId }>;
export type OtherRegistry = Invalid<"the credential is for another registry than the image's", { credential: CredentialId; registry: RegistryName; image: ImageName }>;
export type SecretInUse = Conflict<"something still refers to the secret", { secret: SecretRef }>;
export type StoreInUse = Conflict<"something still refers to a secret in the store", { store: StoreId }>;
