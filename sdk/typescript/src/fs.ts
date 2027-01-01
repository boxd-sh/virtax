import type { MachineId } from "./common.js";
import type { OciMachine } from "./machine.js";

export type FsPath = string | Uint8Array;

export type FsWriteData = string | Uint8Array | Iterable<Uint8Array> | AsyncIterable<Uint8Array>;

export type FsEntryType = "file" | "directory" | "symlink" | "other";

export interface FsEntry {
  /** Its name, with every character its bytes say: a byte-order mark at its start is kept, so two names that differ
   * by one are two names. `nameBytes` are the bytes themselves. */
  readonly name: string;
  readonly nameBytes: Uint8Array;
  /** Its path, with every character its bytes say, a byte-order mark among them; `pathBytes` are the bytes. */
  readonly path: string;
  readonly pathBytes: Uint8Array;
  readonly type: FsEntryType;
  readonly target: FsEntryType | null;
  readonly isDir: boolean;
  readonly isFile: boolean;
  readonly isSymlink: boolean;
  readonly size: number;
  readonly mode: number;
  readonly modified: Date;
  readonly uid: number;
  readonly gid: number;
  readonly symlink: string | null;
}

type Inside = OciMachine | MachineId;

export interface As {
  /** The user of the machine the operation is done as: the user the machine's command runs as, unless given. */
  readonly user?: string;
}

export interface MachineFs {
  read(machine: Inside, path: FsPath, options?: { offset?: number; length?: number } & As): Promise<Uint8Array>;
  readStream(machine: Inside, path: FsPath, options?: { offset?: number; length?: number } & As): AsyncIterable<Uint8Array>;
  /** The file's text, with every character of the file: a byte-order mark at its start is kept, so the text written
   * back is the file's bytes. A caller who parses the text takes a mark off itself (JSON.parse refuses a leading one), or reads the bytes with `read`. */
  readText(machine: Inside, path: FsPath, options?: As): Promise<string>;
  write(machine: Inside, path: FsPath, data: FsWriteData, options?: { mode?: number } & As): Promise<FsEntry>;
  stat(machine: Inside, path: FsPath, options?: As): Promise<FsEntry>;
  exists(machine: Inside, path: FsPath, options?: As): Promise<boolean>;
  list(machine: Inside, path: FsPath, options?: As): Promise<FsEntry[]>;
  mkdir(machine: Inside, path: FsPath, options?: { mode?: number } & As): Promise<void>;
  remove(machine: Inside, path: FsPath, options?: { recursive?: boolean } & As): Promise<void>;
  rename(machine: Inside, from: FsPath, to: FsPath, options?: { overwrite?: boolean } & As): Promise<FsEntry>;
  realpath(machine: Inside, path: FsPath, options?: As): Promise<string>;
}
