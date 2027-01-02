import { proves } from "@/api/types/certificates";
import type { Api } from "../api";
import type { CannotProveWildcard, Certificate, CertificateId, IssuerName, NoSuchCertificate, NoSuchIssuer, OutsideZones } from "../types/certificates";
import type { DnsName, HostName, Zone } from "../types/names";
import { read, until, write, type Ctx } from "./answer";
import { secretMissing } from "./disk";
import { ahead, changed, describe, described, id, later, matches, now, type World } from "./state";

export const noSuchCertificate = (certificate: CertificateId): NoSuchCertificate => ({ failure: "missing", reason: "no such certificate", certificate });
export const noSuchIssuer = (issuer: IssuerName): NoSuchIssuer => ({ failure: "missing", reason: "the configuration has no such issuer", issuer });

export function zoneOf(world: World, name: DnsName): Zone | undefined {
  const bare = name.replace(/^\*\./, "");
  return world.zones
    .filter((zone) => bare === zone.domain || bare.endsWith(`.${zone.domain}`))
    .sort((a, b) => b.domain.length - a.domain.length)[0];
}

export function covers(certificate: Certificate, name: DnsName): boolean {
  return certificate.hostnames.some((each) => {
    if (each === name) return true;
    if (!each.startsWith("*.")) return false;
    const under = each.slice(2);
    if (name.startsWith("*.")) return name.slice(2) === under;
    const dot = name.indexOf(".");
    return dot > 0 && name.slice(dot + 1) === under;
  });
}

function proving(world: World, issuer: Parameters<typeof proves>[0], hostnames: HostName[]): "http" | "dns" {
  const way = proves(issuer);
  if (way !== "both") return way;
  return hostnames.every((hostname) => zoneOf(world, hostname)) ? "dns" : "http";
}

export function provable(world: World, issuer: IssuerName, hostnames: HostName[]): NoSuchIssuer | CannotProveWildcard | OutsideZones | undefined {
  const seen = world.issuers.find((each) => each.name === issuer);
  if (!seen) return noSuchIssuer(issuer);
  if (seen.kind !== "acme") return undefined;
  const way = proving(world, seen, hostnames);
  for (const hostname of hostnames) {
    if (way === "http" && hostname.startsWith("*.")) return { failure: "invalid", reason: "an ACME issuer proving over HTTP cannot get a certificate for a wildcard", hostname };
    if (way === "dns" && !zoneOf(world, hostname)) return { failure: "invalid", reason: "an issuer that proves over DNS can only get names in the cluster's zones", hostname };
  }
  return undefined;
}

export function refreshHosts(world: World): void {
  for (const host of world.hosts) {
    const certificate = world.certificates.find((each) => each.id === host.certificate);
    const ready = host.resolves && (host.mode === "pass" || certificate?.state === "issued");
    if (ready !== host.ready) {
      host.ready = ready;
      changed(world, "host", host.id);
    }
  }
}

export function obtain(world: World, certificate: Certificate): void {
  later(2500, 6000, () => {
    const now = world.certificates.find((each) => each.id === certificate.id);
    if (!now || now.source.kind !== "issuer") return;
    const issuer = world.issuers.find((each) => each.name === (now.source.kind === "issuer" ? now.source.issuer : ""));
    const undelegated = now.hostnames.map((name) => zoneOf(world, name)).find((zone) => zone && !zone.delegated);
    const unresolved = world.hosts.some((host) => host.certificate === now.id && !host.resolves && host.dns.by === "owner");
    if (issuer?.kind === "acme" && proving(world, issuer, now.hostnames) === "dns" && undelegated) {
      later(15000, 30000, () => {
        const still = world.certificates.find((each) => each.id === certificate.id);
        if (!still || still.state !== "pending") return;
        still.state = "failed";
        still.why = `urn:ietf:params:acme:error:dns :: DNS problem: NXDOMAIN looking up TXT for _acme-challenge.${undelegated.domain} - check that a DNS record exists for this domain`;
        changed(world, "certificate", still.id);
      });
      return;
    }
    if (issuer?.kind === "acme" && proving(world, issuer, now.hostnames) === "http" && unresolved) {
      now.state = "failed";
      now.why = `urn:ietf:params:acme:error:dns :: DNS problem: NXDOMAIN looking up A for ${now.hostnames[0]} - check that a DNS record exists for this domain`;
      changed(world, "certificate", now.id);
      return;
    }
    now.state = "issued";
    delete now.why;
    now.expires = ahead(86400 * (issuer?.kind === "ca" ? (issuer.days ?? 90) : 90));
    changed(world, "certificate", now.id);
    refreshHosts(world);
  });
}

export function issued(world: World, hostnames: HostName[], issuer: IssuerName, as: Parameters<typeof described>[0] = {}): Certificate {
  const certificate: Certificate = { id: id("crt"), hostnames, source: { kind: "issuer", issuer }, state: "pending", ...described(as), made: now() };
  world.certificates.push(certificate);
  changed(world, "certificate", certificate.id);
  obtain(world, certificate);
  return certificate;
}

export function issuerArea(ctx: Ctx): Api["issuer"] {
  return {
    get: (request) =>
      read(ctx, (world) => {
        const issuer = world.issuers.find((each) => each.name === request.issuer);
        return issuer ? { ...issuer, default: world.defaultIssuer === issuer.name } : noSuchIssuer(request.issuer);
      }),
    list: () => read(ctx, (world) => ({ issuers: world.issuers, ...(world.defaultIssuer ? { default: world.defaultIssuer } : {}) })),
  };
}

export function certificateArea(ctx: Ctx): Api["certificate"] {
  return {
    given: (request) =>
      write(ctx, (world) => {
        const missing = secretMissing(world, request.certificate) ?? secretMissing(world, request.key);
        if (missing) return missing;
        const store = world.stores.find((each) => each.id === request.certificate.store);
        // As its bytes say, a byte-order mark kept: control reads a block only from a line that begins "-----BEGIN".
        const value = new TextDecoder("utf-8", { ignoreBOM: true }).decode(world.values.get(request.certificate.store)?.get(request.certificate.name) ?? new Uint8Array());
        if (value !== "" && !/^-----BEGIN CERTIFICATE-----/m.test(value) && !/cert|crt|pem/i.test(request.certificate.name)) {
          return { failure: "invalid" as const, reason: "the secrets do not hold a certificate and the key that goes with it" as const, certificate: request.certificate, key: request.key };
        }
        const name = (store?.name ?? "given").replace(/^tls-/, "");
        const certificate: Certificate = {
          id: id("crt"),
          hostnames: [`${name}.acme.dev`, `*.${name}.acme.dev`],
          source: { kind: "secrets", certificate: request.certificate, key: request.key },
          state: "issued",
          expires: ahead(86400 * 365),
          ...described(request),
          made: now(),
        };
        world.certificates.push(certificate);
        changed(world, "certificate", certificate.id);
        return certificate;
      }),
    issue: (request) =>
      write(ctx, (world) => {
        const trouble = provable(world, request.issuer, request.hostnames);
        if (trouble) return trouble;
        return issued(world, request.hostnames, request.issuer, request);
      }),
    get: (request) => read(ctx, (world) => world.certificates.find((each) => each.id === request.certificate) ?? noSuchCertificate(request.certificate)),
    list: (request) =>
      read(ctx, (world) => ({
        certificates: world.certificates.filter(
          (each) =>
            matches(each, request) &&
            (!request.issuer || (each.source.kind === "issuer" && each.source.issuer === request.issuer)) &&
            (!request.covering || covers(each, request.covering)),
        ),
      })),
    update: (request) =>
      write(ctx, (world) => {
        const certificate = world.certificates.find((each) => each.id === request.certificate);
        if (!certificate) return noSuchCertificate(request.certificate);
        describe(certificate, request);
        changed(world, "certificate", certificate.id);
        return certificate;
      }),
    ready: (request) =>
      read(ctx, async (world) => {
        if (!world.certificates.some((each) => each.id === request.certificate)) return noSuchCertificate(request.certificate);
        return until(() => {
          const certificate = world.certificates.find((each) => each.id === request.certificate);
          if (!certificate) return noSuchCertificate(request.certificate);
          return certificate.state === "issued" || certificate.state === "failed" ? certificate : undefined;
        });
      }),
    renew: (request) =>
      write(ctx, (world) => {
        const certificate = world.certificates.find((each) => each.id === request.certificate);
        if (!certificate) return noSuchCertificate(request.certificate);
        if (certificate.source.kind !== "issuer") return { failure: "invalid" as const, reason: "only a certificate from an issuer can be got anew" as const, certificate: certificate.id };
        if (certificate.state !== "issued") {
          certificate.state = "pending";
          delete certificate.why;
          changed(world, "certificate", certificate.id);
        }
        obtain(world, certificate);
        return certificate;
      }),
    remove: (request) =>
      write(ctx, (world) => {
        const certificate = world.certificates.find((each) => each.id === request.certificate);
        if (!certificate) return noSuchCertificate(request.certificate);
        if (world.hosts.some((host) => host.certificate === certificate.id)) return { failure: "conflict" as const, reason: "hosts still show the certificate" as const, certificate: certificate.id };
        world.certificates = world.certificates.filter((each) => each !== certificate);
        world.forHost.delete(certificate.id);
        changed(world, "certificate", certificate.id, true);
        return { removed: certificate.id };
      }),
  };
}
