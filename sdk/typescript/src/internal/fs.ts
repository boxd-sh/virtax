import { pieces } from "./pieces.js";
import type { MachineId } from "../common.js";
import type { As, FsEntry, FsEntryType, FsPath, FsWriteData, MachineFs } from "../fs.js";
import type { OciMachine } from "../machine.js";
import { VirtaxError, failed } from "../errors.js";
import { bytes, concat, present, ref, time, word } from "./convert.js";
import { inward } from "./ids.js";
import type { Wire } from "./wire.js";

type W = Record<string, any>;
type Inside = OciMachine | MachineId;

// A byte-order mark is a character of the text like any other, kept wherever it stands, as codec.ts keeps it: text
// written back is then the bytes read, and two names that differ in their bytes are never the same text.
const utf8 = new TextDecoder("utf-8", { ignoreBOM: true });

function pathIn(path: FsPath): Uint8Array {
  return bytes(path);
}

function typeOut(wire: unknown): FsEntryType {
  return word(wire, "entry_type") as FsEntryType;
}

export function entryOut(wire: W): FsEntry {
  const nameBytes = new Uint8Array(wire["name"] ?? []);
  const pathBytes = new Uint8Array(wire["path"] ?? []);
  const type = typeOut(wire["type"]);
  const target = present(wire, "target") ? typeOut(wire["target"]) : null;
  const symlink = present(wire, "symlink") ? utf8.decode(wire["symlink"]) : null;
  return {
    name: utf8.decode(nameBytes),
    nameBytes,
    path: utf8.decode(pathBytes),
    pathBytes,
    type,
    target,
    isDir: target === "directory",
    isFile: target === "file",
    isSymlink: type === "symlink",
    size: wire["size"] ?? 0,
    mode: wire["mode"] ?? 0,
    modified: time(wire["modified"]),
    uid: wire["uid"] ?? 0,
    gid: wire["gid"] ?? 0,
    symlink,
  };
}

function as(options: As): W {
  return options.user !== undefined ? { user: options.user } : {};
}


async function* chunksOf(data: FsWriteData): AsyncIterable<Uint8Array> {
  if (typeof data === "string" || data instanceof Uint8Array) {
    yield* pieces(bytes(data));
    return;
  }
  for await (const chunk of data as AsyncIterable<Uint8Array>) yield* pieces(chunk);
}

export class Files implements MachineFs {
  constructor(private readonly wire: Wire) {}

  async read(machine: Inside, path: FsPath, options: { offset?: number; length?: number } & As = {}): Promise<Uint8Array> {
    const parts: Uint8Array[] = [];
    for await (const chunk of this.readStream(machine, path, options)) parts.push(chunk);
    return concat(parts);
  }

  async *readStream(machine: Inside, path: FsPath, options: { offset?: number; length?: number } & As = {}): AsyncIterable<Uint8Array> {
    const request: W = { machine: inward("machine", ref(machine)), path: pathIn(path), ...as(options) };
    if (options.offset !== undefined) request["offset"] = options.offset;
    if (options.length !== undefined) request["length"] = options.length;
    let sent = 0;
    let said: number | undefined;
    for await (const read of this.wire.stream("Fs", "Read", request, undefined, true)) {
      if (read["read"] === "bytes") {
        const chunk = new Uint8Array(read["bytes"] ?? []);
        sent += chunk.byteLength;
        yield chunk;
      } else if (read["read"] === "end") {
        said = read["end"]["sent"];
      }
    }
    if (said !== sent) {
      throw new VirtaxError({ class: "unavailable", code: "cut-short", proposed: true, message: "the file's contents ended before all of them arrived" });
    }
  }

  async readText(machine: Inside, path: FsPath, options: As = {}): Promise<string> {
    return utf8.decode(await this.read(machine, path, options));
  }

  async write(machine: Inside, path: FsPath, data: FsWriteData, options: { mode?: number } & As = {}): Promise<FsEntry> {
    const first: W = { machine: inward("machine", ref(machine)), path: pathIn(path), ...as(options) };
    if (options.mode !== undefined) first["mode"] = options.mode;
    if (typeof data === "string" || data instanceof Uint8Array) first["size"] = bytes(data).byteLength;
    const wire = this.wire;
    async function* requests(): AsyncIterable<W> {
      yield { start: first };
      for await (const chunk of chunksOf(data)) yield { chunk: { bytes: chunk } };
    }
    return entryOut(await wire.upload("Fs", "Write", requests()));
  }

  async stat(machine: Inside, path: FsPath, options: As = {}): Promise<FsEntry> {
    return entryOut(await this.wire.unary("Fs", "Stat", { machine: inward("machine", ref(machine)), path: pathIn(path), ...as(options) }));
  }

  async exists(machine: Inside, path: FsPath, options: As = {}): Promise<boolean> {
    try {
      await this.stat(machine, path, options);
      return true;
    } catch (error) {
      if (failed(error, "missing") && (error.failure.code as string) === "not-found") return false;
      throw error;
    }
  }

  async list(machine: Inside, path: FsPath, options: As = {}): Promise<FsEntry[]> {
    const entries: FsEntry[] = [];
    for await (const entry of this.wire.stream("Fs", "List", { machine: inward("machine", ref(machine)), path: pathIn(path), ...as(options) }, undefined, true)) entries.push(entryOut(entry));
    return entries;
  }

  async mkdir(machine: Inside, path: FsPath, options: { mode?: number } & As = {}): Promise<void> {
    await this.wire.unary("Fs", "Mkdir", { machine: inward("machine", ref(machine)), path: pathIn(path), ...(options.mode !== undefined ? { mode: options.mode } : {}), ...as(options) });
  }

  async remove(machine: Inside, path: FsPath, options: { recursive?: boolean } & As = {}): Promise<void> {
    await this.wire.unary("Fs", "Remove", {
      machine: inward("machine", ref(machine)),
      path: pathIn(path),
      ...(options.recursive !== undefined ? { recursive: options.recursive } : {}),
      ...as(options),
    });
  }

  async rename(machine: Inside, from: FsPath, to: FsPath, options: { overwrite?: boolean } & As = {}): Promise<FsEntry> {
    return entryOut(
      await this.wire.unary("Fs", "Rename", {
        machine: inward("machine", ref(machine)),
        from: pathIn(from),
        to: pathIn(to),
        overwrite: options.overwrite ?? true,
        ...as(options),
      }),
    );
  }

  async realpath(machine: Inside, path: FsPath, options: As = {}): Promise<string> {
    return utf8.decode(new Uint8Array((await this.wire.unary("Fs", "Realpath", { machine: inward("machine", ref(machine)), path: pathIn(path), ...as(options) }))["path"]));
  }
}
