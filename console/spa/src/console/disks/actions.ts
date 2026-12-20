import type { Disk } from "@/api/types/model";
import type { Action, ForEach } from "@/ui/action";
import { api } from "../console";
import { go } from "../places";
import { called, counted } from "../words";

export type DiskForm = "grow" | "describe";

export function diskActions(disk: Disk, open: (form: DiskForm) => void): (Action | "line")[] {
  const name = called(disk, disk.id);
  const making = disk.ready ? undefined : disk.failed !== undefined ? "The disk could not be made" : "The disk is still being made";
  return [
    {
      label: "New machine from this disk",
      does: async () => go({ at: "machines", open: { new: { disk: disk.id } } }),
      off: making ?? (disk.frozen ? "A frozen disk can only be copied. Make a machine from a copy of it instead" : undefined),
    },
    { label: "Copy", does: async () => go({ at: "disks", open: { new: { copy: disk.id } } }), off: making },
    { label: "Grow", does: async () => open("grow"), off: disk.frozen ? "A frozen disk never changes" : undefined },
    { label: "Edit name, labels and tags", does: async () => open("describe") },
    disk.pinned
      ? { label: "Unpin", does: () => api.disk.unpin({ disk: disk.id }), done: `Unpinned ${name}` }
      : { label: "Pin to every worker", does: () => api.disk.pin({ disk: disk.id }), off: making, done: `Pinned ${name}` },
    "line",
    {
      label: "Remove",
      emphasis: "danger",
      does: () => api.disk.remove({ disk: disk.id }),
      asks: {
        title: `Remove the disk ${name}?`,
        says: "Everything written to this disk is gone for good. A disk that a machine has or a point holds cannot be removed.",
        confirm: "Remove disk",
        typed: name,
      },
      done: `Removed the disk ${name}`,
    },
  ];
}

export const forEachDisk: ForEach<Disk>[] = [
  {
    label: "Remove",
    emphasis: "danger",
    each: (disk) => api.disk.remove({ disk: disk.id }),
    asks: (count) => ({
      title: `Remove ${counted(count, "disk", "disks")}?`,
      says: "Everything written to these disks is gone for good. Disks that a machine has or a point holds are not removed.",
      confirm: `Remove ${counted(count, "disk", "disks")}`,
      typed: `${count}`,
    }),
    done: (count) => `Removed ${counted(count, "disk", "disks")}`,
  },
];
