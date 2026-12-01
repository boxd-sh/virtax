import type { Described, DiskId, PointId, Ref } from "./common.js";
import type { Disk } from "./disk.js";
import type { EfiPoint, OciPoint } from "./point.js";
import type { SecretRef } from "./secret.js";

interface ImageCommon {
  readonly disk: DiskId;
}

export interface OciImage extends ImageCommon {
  readonly kind: "oci";
  readonly reference?: string;
  readonly digest?: string;
  readonly defaults: {
    readonly command: readonly string[];
    readonly args: readonly string[];
    readonly env: Readonly<Record<string, string>>;
    readonly workdir?: string;
    readonly user?: string;
  };
}

export interface EfiImage extends ImageCommon {
  readonly kind: "efi";
}

export interface OciResume extends ImageCommon {
  readonly kind: "oci";
  readonly point: PointId;
}
export interface EfiResume extends ImageCommon {
  readonly kind: "efi";
  readonly point: PointId;
}

export type Image = OciImage | EfiImage | OciResume | EfiResume;

export interface Images {
  oci(reference: string, options?: { credentials?: { username: string; password: string | SecretRef } } & Described): Promise<OciImage>;
  oci(disk: Ref<Disk>): Promise<OciImage>;

  efi(disk: Ref<Disk>): Promise<EfiImage>;
  efi(from: { url: string }, options?: Described): Promise<EfiImage>;

  point(point: OciPoint, options?: { disk?: Ref<Disk> }): Promise<OciResume>;
  point(point: EfiPoint, options?: { disk?: Ref<Disk> }): Promise<EfiResume>;
}
