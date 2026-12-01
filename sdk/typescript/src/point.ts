import type { Described, DiskId, MachineId, Matching, PointId, Ref, Update } from "./common.js";
import type { Shape } from "./machine.js";

interface PointCommon extends Described {
  readonly id: PointId;
  readonly of: MachineId;
  readonly shape: Shape;
  readonly disks: Readonly<Record<string, DiskId>>;
  readonly ready: boolean;
}

export interface OciPoint extends PointCommon {
  readonly kind: "oci";
}
export interface EfiPoint extends PointCommon {
  readonly kind: "efi";
}
export type Point = OciPoint | EfiPoint;

export interface Points {
  get(point: PointId): Promise<Point>;
  list(options?: { of?: MachineId } & Matching): Promise<Point[]>;
  update: Update<Point>;
  remove(point: Ref<Point>): Promise<void>;
}
