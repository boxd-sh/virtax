import type { Bytes, Described, DiskId, Matching, PointId, Ref, Update } from "./common.js";
import type { Waiting } from "./machine.js";
import type { RegistryCredential } from "./registry.js";
import type { SecretRef } from "./secret.js";

/**
 * A disk. A machine's flush of it is answered as soon as the storage server on its worker has the write, in memory,
 * and the worker pushes it to the pool in the background. A worker that is told to stop pushes everything first; only
 * a worker that dies without warning loses what it had not pushed yet, never more than one layer may have unpushed.
 * No setting makes a flush wait for the pool.
 */
export interface Disk extends Described {
  readonly id: DiskId;
  readonly size: Bytes;
  /** Whether the disk can be used. A disk made by `create`, `copy` or from an image is not ready at first; `client.waitForReady(disk)` waits until it is. A machine refuses a disk that is not ready (`not-ready`). */
  readonly ready: boolean;
  readonly frozen: boolean;
  readonly from?: { readonly image: string } | { readonly disk: DiskId } | { readonly point: PointId };
  readonly own?: Bytes;
  /** Why a disk that is not ready yet is waiting, in plain words, while it waits. */
  readonly waiting?: string;
}

export interface Disks {
  /** Makes an empty disk, in the background: it answers at once with a disk that is not ready yet. With `{ wait: true }` it answers once the disk is ready, through the API's own `ready`: two calls. A machine refuses a disk that is not ready (`not-ready`). */
  create(options: { size: Bytes } & Described, waiting?: Waiting): Promise<Disk>;

  /** Copies a disk, in the background: it answers at once with a copy that is not ready yet. With `{ wait: true }` it answers once the copy is ready: two calls. */
  copy(disk: Ref<Disk>, options?: Described, waiting?: Waiting): Promise<Disk>;

  /** Makes a disk from an OCI image, such as `docker.io/library/nginx:1.27`, in the background: it answers at once with a disk that is not ready yet, and the disk is ready when the image has been turned into a block. `credentials` signs in to the image's registry: as registry credentials saved earlier, which have to be for that registry (`other-registry`), or as a user and password given for this one image. With `{ wait: true }` it answers once the disk is ready, through the API's own `ready`: two calls. */
  fromImage(image: string, options?: { credentials?: Ref<RegistryCredential> | { username: string; password: string | SecretRef } } & Described, waiting?: Waiting): Promise<Disk>;

  /** Makes a disk that holds, byte for byte, the raw disk image a URL serves, in the background: it answers at once with a disk that is not ready yet, and the disk is ready when all of it has arrived. With `{ wait: true }` it answers once the disk is ready: two calls. */
  fromUrl(url: string, options?: Described, waiting?: Waiting): Promise<Disk>;

  grow(disk: Ref<Disk>, options: { size: Bytes }): Promise<Disk>;

  get(disk: Ref<Disk>): Promise<Disk>;
  list(options?: { frozen?: boolean; unused?: boolean } & Matching): Promise<Disk[]>;
  update: Update<Disk>;
  remove(disk: Ref<Disk>): Promise<void>;
}
