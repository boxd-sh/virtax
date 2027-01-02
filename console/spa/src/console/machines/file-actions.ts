import type { Placed } from "@/api/types/cluster";
import type { Entry } from "@/api/types/files";
import { fail, type Failure } from "@/kit/failure";
import type { Action } from "@/ui/action";
import { api } from "../console";
import { go } from "../places";
import { called } from "../words";
import { readable, savedName, shown } from "./file-words";

function save(parts: Uint8Array[], name: string): void {
  const blob = new Blob(parts as BlobPart[], { type: "application/octet-stream" });
  const link = document.createElement("a");
  link.href = URL.createObjectURL(blob);
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(link.href), 10_000);
}

export function download(machine: Placed, entry: Entry): Promise<unknown> {
  return new Promise<unknown>((done) => {
    const parts: Uint8Array[] = [];
    let arrived = 0;
    let said: number | undefined;
    api.fs.read({ machine: machine.id, path: entry.path }).open({
      item: (item) => {
        if ("bytes" in item) {
          parts.push(item.bytes);
          arrived += item.bytes.length;
        } else if ("end" in item) {
          said = item.end.sent;
        }
      },
      end: (ending) => {
        if (ending.failure) return done(readable(ending.failure as Failure));
        if (said === undefined) return done(fail("unavailable", "the file stopped coming before its end", { arrived }));
        if (said !== arrived) return done(fail("invalid", "fewer or more bytes arrived than the read said it sent", { said, arrived }));
        save(parts, savedName(entry.name));
        done({ saved: arrived });
      },
    });
  });
}

export function entryActions(machine: Placed, entry: Entry, here: string): (Action | "line")[] {
  const name = shown(entry.name);
  const where = called(machine, machine.id);
  const directory = entry.type === "directory";
  return [
    {
      label: entry.target === "directory" ? "Open" : "Details",
      does: async () =>
        entry.target === "directory"
          ? go({ at: "machines", open: machine.id, tab: "files", path: shown(entry.path) })
          : go({ at: "machines", open: machine.id, tab: "files", path: here, doing: { entry: shown(entry.path) } }),
    },
    {
      label: "Download",
      does: () => download(machine, entry),
      done: `Downloaded ${name} from ${where}`,
      off: entry.target === "file" ? undefined : "Only a file can be downloaded; a directory cannot be read out as one",
    },
    { label: "Rename or move", does: async () => go({ at: "machines", open: machine.id, tab: "files", path: here, doing: { rename: shown(entry.path) } }) },
    "line",
    {
      label: "Remove",
      emphasis: "danger",
      does: async () => readable(await api.fs.remove({ machine: machine.id, path: entry.path, recursive: directory })),
      asks: {
        title: `Remove ${name} from ${where}?`,
        says: directory
          ? "The directory is removed with everything in it, however deep. Nothing inside a machine can be brought back once it is removed."
          : entry.type === "symlink"
            ? "The symlink is removed; what it points to stays."
            : "The file is removed. Nothing inside a machine can be brought back once it is removed.",
        confirm: directory ? "Remove directory" : "Remove",
        typed: directory ? name : undefined,
      },
      done: `Removed ${name} from ${where}`,
    },
  ];
}
