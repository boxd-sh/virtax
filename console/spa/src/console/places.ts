import { useSyncExternalStore } from "react";

export type MachineTab = "overview" | "devices" | "inside" | "points" | "reach" | "console" | "shell" | "logs" | "files" | "events";
export type MachineForm =
  | "stop"
  | "capture"
  | "move"
  | "resize"
  | "describe"
  | "plug"
  | { egress: string }
  | { names: string }
  | "environment"
  | "services"
  | { entry: string }
  | { rename: string }
  | "mkdir"
  | "write";

export type Making<From> = "new" | { new: From };

export type Narrowed = { words?: string; labels?: Record<string, string>; tags?: string[]; sort?: string; going?: "up" | "down"; more?: Record<string, string> };

export type Place = (
  | { at: "machines"; open?: string | Making<{ point: string } | { disk: string }>; tab?: MachineTab; doing?: MachineForm; disk?: string; on?: string; path?: string }
  | { at: "disks"; open?: string | Making<{ copy: string }> }
  | { at: "networks"; open?: string | "new" }
  | { at: "points"; open?: string }
  | { at: "ports"; open?: string | Making<{ machine: string }>; range?: string; machine?: string }
  | { at: "gateways"; open?: string | Making<{ machine: string }>; range?: string; machine?: string }
  | { at: "hosts"; open?: string | Making<{ machine: string }>; machine?: string; certificate?: string }
  | { at: "zones"; open?: string | "new" }
  | { at: "certificates"; open?: string | "new"; issuer?: string; covering?: string }
  | { at: "ranges"; open?: string }
  | { at: "issuers"; open?: string }
  | { at: "secrets"; open?: string | "new" }
  | { at: "credentials"; open?: string | "new" }
  | { at: "nodes"; open?: string | "new" }
  | { at: "storage" }
  | { at: "services"; open?: { host: string } | { guest: string } }
  | { at: "events"; machine?: string; node?: string }
  | { at: "license" }
  | { at: "keys"; open?: string | "new" }
  | { at: "approve"; code?: string }
) & { narrowed?: Narrowed };

export type At = Place["at"];

const places: readonly At[] = ["machines", "disks", "networks", "points", "ports", "gateways", "hosts", "zones", "certificates", "ranges", "issuers", "secrets", "credentials", "nodes", "storage", "services", "events", "license", "keys", "approve"];
const paths: Partial<Record<At, string>> = { credentials: "registry-credentials" };
const tabs: readonly MachineTab[] = ["overview", "devices", "inside", "points", "reach", "console", "shell", "logs", "files", "events"];
const forms = ["stop", "capture", "move", "resize", "describe", "plug", "environment", "services", "mkdir", "write"] as const;

function narrowedFrom(query: URLSearchParams): Narrowed | undefined {
  const narrowed: Narrowed = {};
  const words = query.get("q");
  if (words) narrowed.words = words;
  const labels = query.getAll("label");
  if (labels.length > 0) {
    narrowed.labels = Object.fromEntries(labels.map((pair) => {
      const at = pair.indexOf("=");
      return at < 0 ? [pair, ""] : [pair.slice(0, at), pair.slice(at + 1)];
    }));
  }
  const tags = query.getAll("tag");
  if (tags.length > 0) narrowed.tags = tags;
  const sort = query.get("sort");
  if (sort) {
    narrowed.sort = sort;
    narrowed.going = query.get("going") === "down" ? "down" : "up";
  }
  const more: Record<string, string> = {};
  for (const [key, value] of query) if (key.startsWith("only.")) more[key.slice(5)] = value;
  if (Object.keys(more).length > 0) narrowed.more = more;
  return Object.keys(narrowed).length > 0 ? narrowed : undefined;
}

function optional(query: URLSearchParams, name: string): string | undefined {
  return query.get(name) ?? undefined;
}

export function parse(path: string, search: string): Place {
  const query = new URLSearchParams(search);
  const parts = path.split("/").filter(Boolean).map(decodeURIComponent);
  const first = Object.entries(paths).find(([, written]) => written === parts[0])?.[0] ?? parts[0] ?? "";
  const at = (places as readonly string[]).includes(first) ? (first as At) : "machines";
  const narrowed = narrowedFrom(query);
  const id = parts[1];
  switch (at) {
    case "machines": {
      const point = query.get("point");
      const disk = query.get("disk");
      const open = id === undefined ? undefined : id === "new" ? (point ? { new: { point } } : disk ? { new: { disk } } : ("new" as const)) : id;
      const tab = (tabs as readonly string[]).includes(parts[2] ?? "") ? (parts[2] as MachineTab) : undefined;
      const doing = query.get("doing");
      const name = query.get("name") ?? "";
      const form: MachineForm | undefined =
        doing === "egress" ? { egress: query.get("net") ?? "" } : doing === "names" ? { names: query.get("net") ?? "" } : doing === "entry" ? { entry: name } : doing === "rename" ? { rename: name } : (forms as readonly string[]).includes(doing ?? "") ? (doing as MachineForm) : undefined;
      return { at, open, tab, doing: form, disk: id === "new" ? undefined : (disk ?? undefined), on: optional(query, "worker"), path: optional(query, "path"), narrowed };
    }
    case "disks": {
      const copy = query.get("copy");
      return { at, open: id === undefined ? undefined : id === "new" ? (copy ? { new: { copy } } : "new") : id, narrowed };
    }
    case "ports":
    case "gateways": {
      const machine = query.get("machine") ?? undefined;
      return { at, open: id === undefined ? undefined : id === "new" ? (machine ? { new: { machine } } : "new") : id, range: optional(query, "range"), machine: id === "new" ? undefined : machine, narrowed };
    }
    case "hosts": {
      const machine = query.get("machine") ?? undefined;
      return { at, open: id === undefined ? undefined : id === "new" ? (machine ? { new: { machine } } : "new") : id, machine: id === "new" ? undefined : machine, certificate: optional(query, "certificate"), narrowed };
    }
    case "certificates":
      return { at, open: id, issuer: optional(query, "issuer"), covering: optional(query, "covering"), narrowed };
    case "services":
      return { at, open: id === "host" && parts[2] ? { host: parts[2] } : id === "guest" && parts[2] ? { guest: parts[2] } : undefined, narrowed };
    case "events":
      return { at, machine: optional(query, "machine"), node: optional(query, "node"), narrowed };
    case "approve":
      return { at, code: optional(query, "code") };
    default:
      return { at, open: id, narrowed } as Place;
  }
}

function narrowedInto(query: URLSearchParams, narrowed?: Narrowed) {
  if (!narrowed) return;
  if (narrowed.words) query.set("q", narrowed.words);
  for (const [key, value] of Object.entries(narrowed.labels ?? {})) query.append("label", `${key}=${value}`);
  for (const tag of narrowed.tags ?? []) query.append("tag", tag);
  if (narrowed.sort) {
    query.set("sort", narrowed.sort);
    if (narrowed.going === "down") query.set("going", "down");
  }
  for (const [key, value] of Object.entries(narrowed.more ?? {})) query.set(`only.${key}`, value);
}

export function address(place: Place): string {
  const parts: string[] = [paths[place.at] ?? place.at];
  const query = new URLSearchParams();
  const open = "open" in place ? place.open : undefined;
  if (place.at === "services" && place.open) {
    if ("host" in place.open) parts.push("host", place.open.host);
    else parts.push("guest", place.open.guest);
  } else if (typeof open === "string") {
    parts.push(open);
  } else if (open && typeof open === "object" && "new" in open) {
    parts.push("new");
    for (const [key, value] of Object.entries(open.new as Record<string, string>)) query.set(key, value);
  }
  switch (place.at) {
    case "machines":
      if (place.tab && typeof place.open === "string") parts.push(place.tab);
      if (place.doing !== undefined) {
        const doing = place.doing;
        if (typeof doing === "string") query.set("doing", doing);
        else if ("egress" in doing) {
          query.set("doing", "egress");
          query.set("net", doing.egress);
        } else if ("names" in doing) {
          query.set("doing", "names");
          query.set("net", doing.names);
        } else if ("entry" in doing) {
          query.set("doing", "entry");
          query.set("name", doing.entry);
        } else {
          query.set("doing", "rename");
          query.set("name", doing.rename);
        }
      }
      if (place.path) query.set("path", place.path);
      if (place.disk) query.set("disk", place.disk);
      if (place.on) query.set("worker", place.on);
      break;
    case "ports":
    case "gateways":
      if (place.range) query.set("range", place.range);
      if (place.machine) query.set("machine", place.machine);
      break;
    case "hosts":
      if (place.machine) query.set("machine", place.machine);
      if (place.certificate) query.set("certificate", place.certificate);
      break;
    case "certificates":
      if (place.issuer) query.set("issuer", place.issuer);
      if (place.covering) query.set("covering", place.covering);
      break;
    case "events":
      if (place.machine) query.set("machine", place.machine);
      if (place.node) query.set("node", place.node);
      break;
    case "approve":
      if (place.code) query.set("code", place.code);
      break;
  }
  narrowedInto(query, place.narrowed);
  const search = query.toString();
  return `/${parts.map(encodeURIComponent).join("/")}${search ? `?${search}` : ""}`;
}

const browser = typeof window !== "undefined";
let current: Place = browser ? parse(location.pathname, location.search) : { at: "machines" };
const listeners = new Set<() => void>();

function changed() {
  current = parse(location.pathname, location.search);
  for (const listener of listeners) listener();
}

if (browser) window.addEventListener("popstate", changed);

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

export function useHere(): Place {
  return useSyncExternalStore(subscribe, () => current);
}

export function here(): Place {
  return current;
}

export function go(place: Place): void {
  const next = address(place);
  if (next !== `${location.pathname}${location.search}`) history.pushState(null, "", next);
  changed();
}

export function replace(place: Place): void {
  history.replaceState(null, "", address(place));
  changed();
}

export function close(): void {
  const now = current;
  const list: Place = { at: now.at, narrowed: now.narrowed } as Place;
  if (now.at === "machines" && typeof now.open === "string" && now.doing !== undefined) {
    go({ ...now, doing: undefined });
    return;
  }
  for (const kept of ["range", "machine", "certificate", "issuer", "covering", "disk", "on"] as const) {
    if (kept in now && (now as Record<string, unknown>)[kept] !== undefined && !(kept === "machine" && typeof (now as { open?: unknown }).open === "object")) {
      (list as Record<string, unknown>)[kept] = (now as Record<string, unknown>)[kept];
    }
  }
  go(list);
}
