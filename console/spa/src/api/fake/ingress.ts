import type { Api } from "../api";
import type { Gateway, GatewayId, NoSuchGateway, NotAKey, SshKey } from "../types/gateways";
import type { NotAPort, NotGiven } from "../types/ingress";
import type { NoFreePort, NoSuchPort, NoSuchRange, NotForPorts, NotInRange, OutsideAddress, PortId, PortNumber, Ports, PortTaken, Protocol, Range, RangeName, Target } from "../types/ingress";
import type { MachineId, NoSuchDevice } from "../types/machine";
import type { NoInit } from "../types/model";
import { read, write, type Ctx } from "./answer";
import { noSuchMachine } from "./machine";
import { fingerprint, hostKey } from "./seed";
import { changed, describe, described, id, matches, now, pick, type World } from "./state";

const noSuchRange = (range: RangeName): NoSuchRange => ({ failure: "missing", reason: "no such range", range });
const noSuchPort = (port: PortId): NoSuchPort => ({ failure: "missing", reason: "no such public port", port });
const noSuchGateway = (gateway: GatewayId): NoSuchGateway => ({ failure: "missing", reason: "no such gateway", gateway });
const notAKey: NotAKey = { failure: "invalid", reason: "this is not a public key in OpenSSH's form" };

const leftOut = (field: string): NotGiven => ({ failure: "invalid", reason: `the request leaves out ${field}`, field });
const notAPort = (asked: { port: number } | { ports: { from: number; to: number } }): NotAPort => ({ failure: "invalid", reason: "this is not a port, or not a span of ports", ...asked });

/** What control answers at its door for the ports of a request, before anything is looked up: a port of nothing is not given (the asked port, then where it points), then a number above 65535 or a span that ends before it begins is not a port. */
export function door(asked: PortNumber | Ports | undefined, to: { port: number } | undefined): NotGiven | NotAPort | undefined {
  if (typeof asked === "number" && asked === 0) return leftOut("port.port");
  if (typeof asked === "object" && asked.from === 0) return leftOut("port.ports.from");
  if (typeof asked === "object" && asked.to === 0) return leftOut("port.ports.to");
  if (to && to.port === 0) return leftOut("to.port");
  if (typeof asked === "number" && asked > 65535) return notAPort({ port: asked });
  if (typeof asked === "object" && (asked.from > 65535 || asked.to > 65535 || asked.from > asked.to)) return notAPort({ ports: { from: asked.from, to: asked.to } });
  if (to && to.port > 65535) return notAPort({ port: to.port });
  return undefined;
}

function taken(world: World, address: OutsideAddress, port: PortNumber, protocol: Protocol): boolean {
  return (
    world.ports.some((each) => each.address === address && each.port === port && each.protocol === protocol) ||
    (protocol === "tcp" && world.gateways.some((each) => each.address === address && each.port === port))
  );
}

function allocated(
  world: World,
  range: Range,
  ask: { protocol: Protocol; address?: OutsideAddress; port?: PortNumber | Ports },
): { address: OutsideAddress; port: PortNumber } | NotInRange | NotForPorts | PortTaken | NoFreePort {
  if (range.use === "hosts") return { failure: "invalid", reason: "the range's addresses are for hosts, and none of their ports is given out", range: range.name };
  const addresses = range.held.map((held) => held.address);
  if (ask.address && !addresses.includes(ask.address)) return { failure: "invalid", reason: "the address is not one of the range's", address: ask.address };
  const candidates = ask.address ? [ask.address] : [...addresses].sort(() => Math.random() - 0.5);
  if (typeof ask.port === "number") {
    const port = ask.port;
    const free = candidates.find((address) => !taken(world, address, port, ask.protocol));
    if (!free) return ask.address ? { failure: "conflict", reason: "the port is taken", port, address: ask.address } : { failure: "conflict", reason: "the port is taken", port };
    return { address: free, port };
  }
  const span = ask.port ?? { from: 20000, to: 32767 };
  for (const address of candidates) {
    const free: PortNumber[] = [];
    for (let port = span.from; port <= span.to && free.length < 64; port++) if (!taken(world, address, port, ask.protocol)) free.push(port);
    if (free.length > 0) return { address, port: pick(free) };
  }
  return ask.address ? { failure: "exhausted", reason: "no port is free", address: ask.address } : { failure: "exhausted", reason: "no port is free" };
}

function target(world: World, to: Target | undefined) {
  if (!to) return undefined;
  const machine = world.machines.find((each) => each.id === to.machine);
  if (!machine) return noSuchMachine(to.machine);
  if (!machine.shape.devices.some((device) => device.kind === "net" && device.name === to.net)) {
    const failure: NoSuchDevice = { failure: "missing", reason: "the machine has no block or net of this name", name: to.net };
    return failure;
  }
  return undefined;
}

function ociMachine(world: World, machine: MachineId | undefined) {
  if (!machine) return undefined;
  const found = world.machines.find((each) => each.id === machine);
  if (!found) return noSuchMachine(machine);
  if (found.shape.kind === "efi") {
    const failure: NoInit = { failure: "conflict", reason: "nothing of virtax runs inside an efi machine", machine };
    return failure;
  }
  return undefined;
}

function isKey(key: string): boolean {
  return /^(ssh-(ed25519|rsa|dss)|ecdsa-sha2-nistp(256|384|521)|sk-ssh-ed25519@openssh\.com|sk-ecdsa-sha2-nistp256@openssh\.com) [A-Za-z0-9+/]{16,}={0,3}( .*)?$/.test(key.trim());
}

function sshKey(request: { key: string; users?: string[]; name?: string; labels?: Record<string, string>; tags?: string[] }): SshKey {
  const key: SshKey = { id: id("shk"), key: request.key.trim(), fingerprint: fingerprint(request.key.trim().split(" ").slice(0, 2).join(" ")), ...described(request), made: now() };
  if (request.users && request.users.length > 0) key.users = request.users;
  return key;
}

export function rangeArea(ctx: Ctx): Api["range"] {
  return {
    get: (request) => read(ctx, (world) => world.ranges.find((each) => each.name === request.range) ?? noSuchRange(request.range)),
    list: () => read(ctx, (world) => ({ ranges: world.ranges })),
  };
}

export function portArea(ctx: Ctx): Api["port"] {
  return {
    allocate: (request) =>
      write(ctx, (world) => {
        const refused = door(request.port, request.to);
        if (refused) return refused;
        const range = world.ranges.find((each) => each.name === request.range);
        if (!range) return noSuchRange(request.range);
        const at = allocated(world, range, request);
        if ("failure" in at) return at;
        const trouble = target(world, request.to);
        if (trouble) return trouble;
        const port = { id: id("prt"), range: range.name, address: at.address, port: at.port, protocol: request.protocol, ...described(request), made: now() };
        const out = { ...port, ...(request.to ? { to: request.to } : {}), ...(request.from && request.from.length > 0 ? { from: request.from } : {}) };
        world.ports.push(out);
        changed(world, "port", out.id);
        return out;
      }),
    get: (request) => read(ctx, (world) => world.ports.find((each) => each.id === request.port) ?? noSuchPort(request.port)),
    list: (request) =>
      read(ctx, (world) => ({
        ports: world.ports.filter((each) => matches(each, request) && (!request.range || each.range === request.range) && (!request.machine || each.to?.machine === request.machine)),
      })),
    update: (request) =>
      write(ctx, (world) => {
        const port = world.ports.find((each) => each.id === request.port);
        if (!port) return noSuchPort(request.port);
        describe(port, request);
        changed(world, "port", port.id);
        return port;
      }),
    point: (request) =>
      write(ctx, (world) => {
        const refused = door(undefined, request.to);
        if (refused) return refused;
        const port = world.ports.find((each) => each.id === request.port);
        if (!port) return noSuchPort(request.port);
        const trouble = target(world, request.to);
        if (trouble) return trouble;
        if (request.to) port.to = request.to;
        else delete port.to;
        changed(world, "port", port.id);
        return port;
      }),
    allow: (request) =>
      write(ctx, (world) => {
        const port = world.ports.find((each) => each.id === request.port);
        if (!port) return noSuchPort(request.port);
        if (request.from && request.from.length > 0) port.from = request.from;
        else delete port.from;
        changed(world, "port", port.id);
        return port;
      }),
    release: (request) =>
      write(ctx, (world) => {
        const port = world.ports.find((each) => each.id === request.port);
        if (!port) return noSuchPort(request.port);
        world.ports = world.ports.filter((each) => each !== port);
        changed(world, "port", port.id, true);
        return { released: port.id };
      }),
  };
}

export function gatewayArea(ctx: Ctx): Api["gateway"] {
  return {
    create: (request) =>
      write(ctx, (world) => {
        const refused = door(request.port, undefined);
        if (refused) return refused;
        const range = world.ranges.find((each) => each.name === request.range);
        if (!range) return noSuchRange(request.range);
        const at = allocated(world, range, { protocol: "tcp", address: request.address, port: request.port });
        if ("failure" in at) return at;
        const trouble = ociMachine(world, request.to);
        if (trouble) return trouble;
        if ((request.keys ?? []).some((each) => !isKey(each.key))) return notAKey;
        const gateway: Gateway = {
          id: id("gtw"),
          range: range.name,
          address: at.address,
          port: at.port,
          held: range.held.find((held) => held.address === at.address)?.by ?? "",
          hostKey: hostKey(),
          keys: (request.keys ?? []).map(sshKey),
          ...described(request),
          made: now(),
        };
        if (request.to) gateway.to = request.to;
        if (request.from && request.from.length > 0) gateway.from = request.from;
        world.gateways.push(gateway);
        changed(world, "gateway", gateway.id);
        return gateway;
      }),
    get: (request) => read(ctx, (world) => world.gateways.find((each) => each.id === request.gateway) ?? noSuchGateway(request.gateway)),
    list: (request) =>
      read(ctx, (world) => ({
        gateways: world.gateways.filter((each) => matches(each, request) && (!request.range || each.range === request.range) && (!request.machine || each.to === request.machine)),
      })),
    update: (request) =>
      write(ctx, (world) => {
        const gateway = world.gateways.find((each) => each.id === request.gateway);
        if (!gateway) return noSuchGateway(request.gateway);
        describe(gateway, request);
        changed(world, "gateway", gateway.id);
        return gateway;
      }),
    point: (request) =>
      write(ctx, (world) => {
        const gateway = world.gateways.find((each) => each.id === request.gateway);
        if (!gateway) return noSuchGateway(request.gateway);
        const trouble = ociMachine(world, request.to);
        if (trouble) return trouble;
        if (request.to) gateway.to = request.to;
        else delete gateway.to;
        changed(world, "gateway", gateway.id);
        return gateway;
      }),
    allow: (request) =>
      write(ctx, (world) => {
        const gateway = world.gateways.find((each) => each.id === request.gateway);
        if (!gateway) return noSuchGateway(request.gateway);
        if (request.from && request.from.length > 0) gateway.from = request.from;
        else delete gateway.from;
        changed(world, "gateway", gateway.id);
        return gateway;
      }),
    authorize: (request) =>
      write(ctx, (world) => {
        const gateway = world.gateways.find((each) => each.id === request.gateway);
        if (!gateway) return noSuchGateway(request.gateway);
        if (!isKey(request.key)) return notAKey;
        const body = request.key.trim().split(" ").slice(0, 2).join(" ");
        const twice = gateway.keys.find((each) => each.key.split(" ").slice(0, 2).join(" ") === body);
        if (twice) return { failure: "conflict" as const, reason: "the gateway has this key already" as const, key: twice.id };
        const key = sshKey(request);
        gateway.keys.push(key);
        changed(world, "gateway", gateway.id);
        return key;
      }),
    revoke: (request) =>
      write(ctx, (world) => {
        const gateway = world.gateways.find((each) => each.id === request.gateway);
        if (!gateway) return noSuchGateway(request.gateway);
        if (!gateway.keys.some((each) => each.id === request.key)) return { failure: "missing" as const, reason: "the gateway has no such key" as const, key: request.key };
        gateway.keys = gateway.keys.filter((each) => each.id !== request.key);
        changed(world, "gateway", gateway.id);
        return { revoked: request.key };
      }),
    remove: (request) =>
      write(ctx, (world) => {
        const gateway = world.gateways.find((each) => each.id === request.gateway);
        if (!gateway) return noSuchGateway(request.gateway);
        world.gateways = world.gateways.filter((each) => each !== gateway);
        changed(world, "gateway", gateway.id, true);
        return { removed: gateway.id };
      }),
  };
}
