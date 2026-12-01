import type { Placed } from "@/api/types/cluster";
import type { Action, ForEach } from "@/ui/action";
import { api } from "../console";
import { go, here, type MachineForm, type MachineTab, type Place } from "../places";
import { called, counted } from "../words";

type AtMachines = Extract<Place, { at: "machines" }>;

export function goMachine(next: Omit<AtMachines, "at" | "narrowed">): void {
  const now = here();
  const list = now.at === "machines" ? { narrowed: now.narrowed, on: now.on } : {};
  const same = now.at === "machines" && now.open === next.open;
  const kept: { tab?: MachineTab; path?: string } = same ? { tab: now.tab, path: now.path } : {};
  go({ at: "machines", ...list, ...kept, ...next });
}

export function doing(machine: string, form: MachineForm, tab?: MachineTab): void {
  goMachine(tab === undefined ? { open: machine, doing: form } : { open: machine, tab, doing: form });
}

export function machineActions(machine: Placed): (Action | "line")[] {
  const name = called(machine, machine.id);
  const id = machine.id;
  const phase = machine.phase;
  const settling = machine.phase !== machine.wanted;
  const busy = settling ? `It is on its way to ${machine.wanted}` : undefined;
  return [
    {
      label: "Start",
      does: () => api.machine.start({ machine: id }),
      done: `Started ${name}`,
      off: busy ?? (phase === "stopped" ? undefined : "Only a stopped machine can be started"),
    },
    { label: "Pause", does: () => api.machine.pause({ machine: id }), done: `Paused ${name}`, off: busy ?? (phase === "running" ? undefined : "Only a running machine can be paused") },
    { label: "Resume", does: () => api.machine.resume({ machine: id }), done: `Resumed ${name}`, off: busy ?? (phase === "paused" ? undefined : "Only a paused machine can be resumed") },
    {
      label: "Hibernate",
      does: () => api.machine.hibernate({ machine: id }),
      done: `Hibernated ${name}`,
      off: busy ?? (phase === "running" || phase === "paused" ? undefined : "Only a running or a paused machine can be hibernated"),
    },
    { label: "Wake", does: () => api.machine.wake({ machine: id }), done: `Woke ${name}`, off: busy ?? (phase === "hibernated" ? undefined : "Only a hibernated machine can be woken") },
    "line",
    {
      label: "Capture a point",
      does: async () => doing(id, "capture"),
      off: phase === "stopped" ? "A stopped machine cannot be captured" : undefined,
    },
    { label: "Move", does: async () => doing(id, "move"), off: phase === "running" ? undefined : "Only a running machine can be moved" },
    { label: "Resize", does: async () => doing(id, "resize"), off: phase === "running" ? undefined : "Only a running machine can be resized" },
    { label: "Edit name, labels and tags", does: async () => doing(id, "describe") },
    "line",
    {
      label: "Stop",
      emphasis: "danger",
      does: async () => doing(id, "stop"),
      off: busy ?? (phase === "stopped" ? "It is already stopped" : undefined),
    },
    {
      label: "Remove",
      emphasis: "danger",
      does: () => api.machine.remove({ machine: id }),
      asks: {
        title: `Remove ${name}?`,
        says: "The machine is gone for good, and the addresses of its nets are free again. Its disks stay, the boot disk too, and so do its points and the public ports and hosts that pointed at it.",
        confirm: "Remove machine",
        typed: name,
      },
      done: `Removed ${name}`,
      off: phase === "stopped" || phase === "hibernated" ? undefined : "Stop the machine first",
    },
  ];
}

export const forEachMachine: ForEach<Placed>[] = [
  { label: "Start", each: (machine) => api.machine.start({ machine: machine.id }), takes: (machine) => machine.phase === "stopped", done: (count) => `Started ${counted(count, "machine", "machines")}` },
  { label: "Pause", each: (machine) => api.machine.pause({ machine: machine.id }), takes: (machine) => machine.phase === "running", done: (count) => `Paused ${counted(count, "machine", "machines")}` },
  { label: "Resume", each: (machine) => api.machine.resume({ machine: machine.id }), takes: (machine) => machine.phase === "paused", done: (count) => `Resumed ${counted(count, "machine", "machines")}` },
  {
    label: "Hibernate",
    each: (machine) => api.machine.hibernate({ machine: machine.id }),
    takes: (machine) => machine.phase === "running" || machine.phase === "paused",
    done: (count) => `Hibernated ${counted(count, "machine", "machines")}`,
  },
  { label: "Wake", each: (machine) => api.machine.wake({ machine: machine.id }), takes: (machine) => machine.phase === "hibernated", done: (count) => `Woke ${counted(count, "machine", "machines")}` },
  {
    label: "Capture points",
    each: (machine) => api.machine.capture({ machine: machine.id }),
    takes: (machine) => machine.phase !== "stopped",
    done: (count) => `Captured ${counted(count, "point", "points")}, one of each machine`,
  },
  {
    label: "Stop",
    emphasis: "danger",
    each: (machine) => api.machine.stop({ machine: machine.id }),
    takes: (machine) => machine.phase !== "stopped",
    asks: (count) => ({
      title: `Stop ${counted(count, "machine", "machines")}?`,
      says: "Each machine is asked to shut down and is ended after 10 seconds. What is in their memory is lost; their disks keep what was written to them.",
      confirm: `Stop ${counted(count, "machine", "machines")}`,
    }),
    done: (count) => `Stopped ${counted(count, "machine", "machines")}`,
  },
  {
    label: "Remove",
    emphasis: "danger",
    each: (machine) => api.machine.remove({ machine: machine.id }),
    takes: (machine) => machine.phase === "stopped" || machine.phase === "hibernated",
    asks: (count) => ({
      title: `Remove ${counted(count, "machine", "machines")}?`,
      says: "The machines are gone for good and their addresses are free again. Their disks and their points stay.",
      confirm: `Remove ${counted(count, "machine", "machines")}`,
      typed: `${count}`,
    }),
    done: (count) => `Removed ${counted(count, "machine", "machines")}`,
  },
];
