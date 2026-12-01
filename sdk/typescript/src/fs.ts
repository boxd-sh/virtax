import type { MachineId } from "./common.js";
import type { OciMachine } from "./machine.js";

export type FsPath = string | Uint8Array;

export type FsWriteData = string | Uint8Array | Iterable<Uint8Array> | AsyncIterable<Uint8Array>;

export type FsEntryType = "file" | "directory" | "symlink" | "other";

export interface FsEntry {
  readonly name: string;
  readonly nameBytes: Uint8Array;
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

export interface MachineFs {
  read(machine: Inside, path: FsPath, options?: { offset?: number; length?: number }): Promise<Uint8Array>;
  readStream(machine: Inside, path: FsPath, options?: { offset?: number; length?: number }): AsyncIterable<Uint8Array>;
  readText(machine: Inside, path: FsPath): Promise<string>;
  write(machine: Inside, path: FsPath, data: FsWriteData, options?: { mode?: number }): Promise<FsEntry>;
  stat(machine: Inside, path: FsPath): Promise<FsEntry>;
  exists(machine: Inside, path: FsPath): Promise<boolean>;
  list(machine: Inside, path: FsPath): Promise<FsEntry[]>;
  mkdir(machine: Inside, path: FsPath, options?: { mode?: number }): Promise<void>;
  remove(machine: Inside, path: FsPath, options?: { recursive?: boolean }): Promise<void>;
  rename(machine: Inside, from: FsPath, to: FsPath, options?: { overwrite?: boolean }): Promise<FsEntry>;
  realpath(machine: Inside, path: FsPath): Promise<string>;
}
