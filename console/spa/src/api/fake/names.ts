import type { Api } from "../api";
import type { CertificateId, IssuerName, NoIssuer, NotCovered } from "../types/certificates";
import type { Host, HostId, NoSuchHost, NoSuchZone, Unneeded, Zone, ZoneId } from "../types/names";
import { read, until, write, type Ctx } from "./answer";
import { covers, issued, noSuchCertificate, provable, refreshHosts, zoneOf } from "./certificates";
import { door } from "./ingress";
import { noSuchMachine } from "./machine";
import { changed, describe, described, id, later, matches, now, type World } from "./state";

const noSuchHost = (host: HostId): NoSuchHost => ({ failure: "missing", reason: "no such host", host });
const noSuchZone = (zone: ZoneId): NoSuchZone => ({ failure: "missing", reason: "no such zone", zone });

function hostAddresses(world: World): string[] {
  return world.ranges.filter((range) => range.use === "hosts").flatMap((range) => range.held.map((held) => held.address));
}

type Certified = { certificate?: CertificateId; issued?: { issuer: IssuerName } };

function certify(world: World, hostname: string, mode: Host["mode"], asked: CertificateId | { issuer: IssuerName } | undefined, host?: HostId) {
  if (mode === "pass") {
    if (asked !== undefined) {
      const failure: Unneeded = host ? { failure: "invalid", reason: "a host that passes TLS through has no certificate", host } : { failure: "invalid", reason: "a host that passes TLS through has no certificate" };
      return failure;
    }
    return {} as Certified;
  }
  if (typeof asked === "string") {
    const certificate = world.certificates.find((each) => each.id === asked);
    if (!certificate) return noSuchCertificate(asked);
    if (!covers(certificate, hostname)) {
      const failure: NotCovered = { failure: "invalid", reason: "the certificate does not cover the host's name in DNS", certificate: asked, hostname };
      return failure;
    }
    return { certificate: asked } as Certified;
  }
  const issuer = asked?.issuer ?? world.defaultIssuer;
  if (!issuer) {
    const failure: NoIssuer = { failure: "invalid", reason: "no certificate and no issuer were given, and the configuration names no default issuer" };
    return failure;
  }
  const trouble = provable(world, issuer, [hostname]);
  if (trouble) return trouble;
  return { issued: { issuer } } as Certified;
}

function dropIssued(world: World, host: Host): void {
  if (!host.certificate) return;
  if (world.forHost.get(host.certificate) !== host.id) return;
  const gone = host.certificate;
  world.forHost.delete(gone);
  world.certificates = world.certificates.filter((each) => each.id !== gone);
  changed(world, "certificate", gone, true);
}

function apply(world: World, host: Host, certified: Certified): void {
  if (certified.certificate) host.certificate = certified.certificate;
  if (certified.issued) {
    const certificate = issued(world, [host.hostname], certified.issued.issuer);
    world.forHost.set(certificate.id, host.id);
    host.certificate = certificate.id;
  }
}

function records(world: World, host: Host, on: boolean): void {
  if (host.dns.by !== "cluster") return;
  const zoneId = host.dns.zone;
  const zone = world.zones.find((each) => each.id === zoneId);
  if (!zone) return;
  zone.records = zone.records.filter((record) => !(record.by === "cluster" && record.name === host.hostname));
  if (on) zone.records.push({ name: host.hostname, kind: "a", values: hostAddresses(world), ttl: 60, by: "cluster" });
  changed(world, "zone", zone.id);
}

export function hostArea(ctx: Ctx): Api["host"] {
  return {
    create: (request) =>
      write(ctx, (world) => {
        const refused = door(undefined, request.to);
        if (refused) return refused;
        if (world.hosts.some((each) => each.hostname === request.hostname)) return { failure: "conflict" as const, reason: "another host has this name in DNS" as const, hostname: request.hostname };
        if (!world.machines.some((each) => each.id === request.to.machine)) return noSuchMachine(request.to.machine);
        const mode = request.mode ?? "http";
        const certified = certify(world, request.hostname, mode, request.certificate);
        if ("failure" in certified) return certified;
        const zone = zoneOf(world, request.hostname);
        const host: Host = {
          id: id("hst"),
          hostname: request.hostname,
          mode,
          to: request.to,
          dns: zone ? { by: "cluster", zone: zone.id } : { by: "owner", addresses: hostAddresses(world) },
          resolves: false,
          ready: false,
          ...described(request),
          made: now(),
        };
        if (request.from && request.from.length > 0) host.from = request.from;
        if (request.proxyProtocol) host.proxyProtocol = true;
        world.hosts.push(host);
        apply(world, host, certified);
        records(world, host, true);
        changed(world, "host", host.id);
        later(1500, 4000, () => {
          const now = world.hosts.find((each) => each.id === host.id);
          if (!now) return;
          const delegated = now.dns.by === "cluster" ? world.zones.find((each) => now.dns.by === "cluster" && each.id === now.dns.zone)?.delegated : !now.hostname.includes("unresolved");
          if (delegated) {
            now.resolves = true;
            changed(world, "host", now.id);
            refreshHosts(world);
          }
        });
        return host;
      }),
    get: (request) => read(ctx, (world) => world.hosts.find((each) => each.id === request.host) ?? noSuchHost(request.host)),
    list: (request) =>
      read(ctx, (world) => ({
        hosts: world.hosts.filter((each) => matches(each, request) && (!request.machine || each.to?.machine === request.machine) && (!request.certificate || each.certificate === request.certificate)),
      })),
    update: (request) =>
      write(ctx, (world) => {
        const host = world.hosts.find((each) => each.id === request.host);
        if (!host) return noSuchHost(request.host);
        describe(host, request);
        changed(world, "host", host.id);
        return host;
      }),
    point: (request) =>
      write(ctx, (world) => {
        const refused = door(undefined, request.to);
        if (refused) return refused;
        const host = world.hosts.find((each) => each.id === request.host);
        if (!host) return noSuchHost(request.host);
        if (!world.machines.some((each) => each.id === request.to.machine)) return noSuchMachine(request.to.machine);
        host.to = request.to;
        changed(world, "host", host.id);
        return host;
      }),
    certify: (request) =>
      write(ctx, (world) => {
        const host = world.hosts.find((each) => each.id === request.host);
        if (!host) return noSuchHost(request.host);
        const certified = certify(world, host.hostname, host.mode, request.certificate, host.id);
        if ("failure" in certified) return certified as Exclude<typeof certified, NoIssuer | Certified>;
        dropIssued(world, host);
        apply(world, host, certified);
        changed(world, "host", host.id);
        refreshHosts(world);
        return host;
      }),
    allow: (request) =>
      write(ctx, (world) => {
        const host = world.hosts.find((each) => each.id === request.host);
        if (!host) return noSuchHost(request.host);
        if (request.from && request.from.length > 0) host.from = request.from;
        else delete host.from;
        changed(world, "host", host.id);
        return host;
      }),
    proxyProtocol: (request) =>
      write(ctx, (world) => {
        const host = world.hosts.find((each) => each.id === request.host);
        if (!host) return noSuchHost(request.host);
        if (request.on) host.proxyProtocol = true;
        else delete host.proxyProtocol;
        changed(world, "host", host.id);
        return host;
      }),
    ready: (request) =>
      read(ctx, async (world) => {
        if (!world.hosts.some((each) => each.id === request.host)) return noSuchHost(request.host);
        return until(() => {
          const host = world.hosts.find((each) => each.id === request.host);
          if (!host) return noSuchHost(request.host);
          return host.ready ? host : undefined;
        });
      }),
    remove: (request) =>
      write(ctx, (world) => {
        const host = world.hosts.find((each) => each.id === request.host);
        if (!host) return noSuchHost(request.host);
        world.hosts = world.hosts.filter((each) => each !== host);
        records(world, host, false);
        dropIssued(world, host);
        changed(world, "host", host.id, true);
        return { removed: host.id };
      }),
  };
}

function inZone(zone: Zone, name: string): boolean {
  return name === zone.domain || name.endsWith(`.${zone.domain}`);
}

export function zoneArea(ctx: Ctx): Api["zone"] {
  return {
    create: (request) =>
      write(ctx, (world) => {
        const domain = request.domain.replace(/\.$/, "").toLowerCase();
        const clash = world.zones.find((zone) => inZone(zone, domain) || domain === zone.domain || zone.domain.endsWith(`.${domain}`));
        if (clash) return { failure: "conflict" as const, reason: "another zone already covers this name, or a name under it" as const, zone: clash.id };
        const zone: Zone = { id: id("zon"), domain, nameServers: ["ns1.virtax.acme.net", "ns2.virtax.acme.net"], delegated: false, records: [], ...described(request), made: now() };
        world.zones.push(zone);
        changed(world, "zone", zone.id);
        return zone;
      }),
    get: (request) => read(ctx, (world) => world.zones.find((each) => each.id === request.zone) ?? noSuchZone(request.zone)),
    list: (request) => read(ctx, (world) => ({ zones: world.zones.filter((each) => matches(each, request)) })),
    update: (request) =>
      write(ctx, (world) => {
        const zone = world.zones.find((each) => each.id === request.zone);
        if (!zone) return noSuchZone(request.zone);
        describe(zone, request);
        changed(world, "zone", zone.id);
        return zone;
      }),
    set: (request) =>
      write(ctx, (world) => {
        const zone = world.zones.find((each) => each.id === request.zone);
        if (!zone) return noSuchZone(request.zone);
        if (!inZone(zone, request.name)) return { failure: "invalid" as const, reason: "the name is not in the zone" as const, name: request.name, zone: zone.id };
        const same = (record: Zone["records"][number]): boolean => record.name === request.name && record.kind === request.kind;
        if (zone.records.some((record) => same(record) && record.by === "cluster")) {
          return { failure: "conflict" as const, reason: "the cluster made this record, and only the cluster changes it" as const, name: request.name, kind: request.kind };
        }
        zone.records = zone.records.filter((record) => !same(record));
        zone.records.push({ name: request.name, kind: request.kind, values: request.values, ttl: request.ttl, by: "caller" });
        changed(world, "zone", zone.id);
        return zone;
      }),
    unset: (request) =>
      write(ctx, (world) => {
        const zone = world.zones.find((each) => each.id === request.zone);
        if (!zone) return noSuchZone(request.zone);
        const record = zone.records.find((each) => each.name === request.name && each.kind === request.kind);
        if (!record) return { failure: "missing" as const, reason: "the zone has no such record" as const, name: request.name, kind: request.kind };
        if (record.by === "cluster") return { failure: "conflict" as const, reason: "the cluster made this record, and only the cluster changes it" as const, name: request.name, kind: request.kind };
        zone.records = zone.records.filter((each) => each !== record);
        changed(world, "zone", zone.id);
        return zone;
      }),
    remove: (request) =>
      write(ctx, (world) => {
        const zone = world.zones.find((each) => each.id === request.zone);
        if (!zone) return noSuchZone(request.zone);
        const used = world.hosts.some((host) => host.dns.by === "cluster" && host.dns.zone === zone.id) || world.certificates.some((each) => each.hostnames.some((name) => inZone(zone, name.replace(/^\*\./, ""))));
        if (used) return { failure: "conflict" as const, reason: "hosts or certificates still use names in the zone" as const, zone: zone.id };
        world.zones = world.zones.filter((each) => each !== zone);
        changed(world, "zone", zone.id, true);
        return { removed: zone.id };
      }),
  };
}
