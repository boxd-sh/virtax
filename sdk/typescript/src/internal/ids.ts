import { VirtaxError } from "../errors.js";

export const prefixes = {
  network: "net_",
  disk: "dsk_",
  machine: "mch_",
  point: "pnt_",
  port: "prt_",
  host: "hst_",
  gateway: "gtw_",
  sshKey: "shk_",
  plugin: "plg_",
  certificate: "crt_",
  zone: "zon_",
  store: "sto_",
  key: "key_",
} as const;

export type IdKind = keyof typeof prefixes;
export type IdOf<Kind extends IdKind> = `${(typeof prefixes)[Kind]}${string}`;

export function outward<Kind extends IdKind>(kind: Kind, wire: string): IdOf<Kind> {
  return `${prefixes[kind]}${wire}` as IdOf<Kind>;
}

export function inward(kind: IdKind, value: string): string {
  return checked(kind, value).slice(prefixes[kind].length);
}

export function checked<Kind extends IdKind>(kind: Kind, value: string): IdOf<Kind> {
  const prefix = prefixes[kind];
  if (typeof value !== "string" || !value.startsWith(prefix) || value.length === prefix.length) {
    throw new VirtaxError({ class: "invalid", code: "not-an-id", proposed: true, message: `${JSON.stringify(value)} is not the id of a ${kind}: it starts with ${prefix}` });
  }
  return value as IdOf<Kind>;
}

export function kindOf(value: string): IdKind | undefined {
  for (const [kind, prefix] of Object.entries(prefixes)) {
    if (value.startsWith(prefix) && value.length > prefix.length) return kind as IdKind;
  }
  return undefined;
}
