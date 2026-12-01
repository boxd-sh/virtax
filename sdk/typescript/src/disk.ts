import type { Bytes, Described, DiskId, MachineId, Matching, PointId, Ref, Update } from "./common.js";

export interface Disk extends Described {
  readonly id: DiskId;
  readonly size: Bytes;
  readonly ready: boolean;
  readonly frozen: boolean;
  readonly usedBy?: MachineId;
  readonly from?: { readonly image: string } | { readonly disk: DiskId } | { readonly point: PointId };
  readonly own?: Bytes;
}

export interface Disks {
  create(options: { size: Bytes } & Described): Promise<Disk>;

  copy(disk: Ref<Disk>, options?: Described): Promise<Disk>;

  grow(disk: Ref<Disk>, options: { size: Bytes }): Promise<Disk>;

  get(disk: DiskId): Promise<Disk>;
  list(options?: { frozen?: boolean; unused?: boolean } & Matching): Promise<Disk[]>;
  update: Update<Disk>;
  remove(disk: Ref<Disk>): Promise<void>;
}
