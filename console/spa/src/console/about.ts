import type { Event } from "@/api/types/control";

type Of = Extract<Event, { what: "changed" }>["of"];
export type About = Exclude<Event["what"], "changed"> | { changed: Of };

export function matches(event: Event, about: readonly About[]): boolean {
  return about.some((one) => (typeof one === "string" ? event.what === one : event.what === "changed" && event.of === one.changed));
}

export const about = {
  machine: [{ changed: "machine" }, "machine-created", "machine-removed", "machine-phase", "machine-moved", "machine-called-off"],
  disk: [{ changed: "disk" }, "disk-created", "disk-ready", "disk-removed"],
  point: [{ changed: "point" }, "point-captured", "point-ready", "point-failed", "point-removed"],
  network: [{ changed: "network" }, "network-created", "network-removed"],
  oneNetwork: [{ changed: "network" }, "network-removed"],
  node: [{ changed: "node" }, "node-joined", "node-left", "node-membership", "node-health", "node-placement", "leader-elected"],
  port: [{ changed: "port" }],
  gateway: [{ changed: "gateway" }],
  host: [{ changed: "host" }],
  zone: [{ changed: "zone" }],
  certificate: [{ changed: "certificate" }],
  store: [{ changed: "store" }],
  credential: [{ changed: "credential" }],
} as const satisfies Record<string, readonly About[]>;
