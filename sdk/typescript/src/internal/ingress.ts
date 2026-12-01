import type { CertificateId, Described, GatewayId, HostId, MachineId, Matching, PortId, Ref, SshKeyId, ZoneId } from "../common.js";
import type { SshGateway, SshKey, Gateways } from "../gateway.js";
import type { Host, HostMode, Hosts, Ports, PublicPort, PublicRange, RangeName, Ranges, Target } from "../ingress.js";
import type { Machine, OciMachine } from "../machine.js";
import type { DnsRecord, RecordKind, Zone, Zones } from "../dns.js";
import type { Certificate, Certificates, Issuer, IssuerName, Issuers } from "../tls.js";
import type { SecretRef } from "../secret.js";
import { VirtaxError } from "../errors.js";
import { describing, described, enumValue, matching, present, ref, time, word } from "./convert.js";
import { inward, outward } from "./ids.js";
import { portOrRangeIn, secretRefIn, secretRefOut } from "./machines.js";
import { notInApi, type Wire } from "./wire.js";

type W = Record<string, any>;

function list(wire: string[] | undefined): string[] {
  return [...(wire ?? [])];
}

function rangeOut(wire: W): PublicRange {
  return {
    name: wire["name"],
    use: word(wire["use"], "range_use") as "ports" | "hosts",
    blocks: list(wire["blocks"]),
    held: (wire["held"] ?? []).map((held: W) => ({ address: held["address"], by: held["by"] })),
  };
}

export class Ranges$ implements Ranges {
  constructor(private readonly wire: Wire) {}

  async get(range: RangeName): Promise<PublicRange> {
    return rangeOut(await this.wire.unary("Range", "Get", { range }));
  }

  async list(): Promise<PublicRange[]> {
    return ((await this.wire.unary("Range", "List", {}))["ranges"] ?? []).map(rangeOut);
  }
}

function portsIn(port: number | { from: number; to: number } | undefined): W {
  if (port === undefined) return {};
  return { port: portOrRangeIn(port) };
}

function targetOut(wire: W): Target {
  return { machine: outward("machine", wire["machine"]), net: wire["net"], port: wire["port"] };
}

function targetIn(to: { machine: Ref<Machine>; net: string; port: number }): W {
  return { machine: inward("machine", ref(to.machine)), net: to.net, port: to.port };
}

function fromOut(wire: W): { from?: string[] } {
  return Array.isArray(wire["from"]) && wire["from"].length > 0 ? { from: list(wire["from"]) } : {};
}

function fromIn(from: readonly string[] | undefined): W {
  return from === undefined ? {} : { from: { blocks: [...from] } };
}

function portOut(wire: W): PublicPort {
  return {
    ...described(wire),
    id: outward("port", wire["id"]),
    range: wire["range"],
    address: wire["address"],
    port: wire["port"],
    protocol: word(wire["protocol"], "protocol") as "tcp" | "udp",
    ...(present(wire, "to") ? { to: targetOut(wire["to"]) } : {}),
    ...fromOut(wire),
  };
}

export class Ports$ implements Ports {
  constructor(private readonly wire: Wire) {}

  async allocate(
    options: {
      range: RangeName;
      protocol: "tcp" | "udp";
      address?: string;
      port?: number | { from: number; to: number };
      to?: { machine: Ref<Machine>; net: string; port: number };
      from?: readonly string[];
    } & Described,
  ): Promise<PublicPort> {
    return portOut(
      await this.wire.unary("Port", "Allocate", {
        ...describing(options),
        range: options.range,
        protocol: enumValue(options.protocol, "protocol"),
        ...(options.address !== undefined ? { address: options.address } : {}),
        ...portsIn(options.port),
        ...(options.to !== undefined ? { to: targetIn(options.to) } : {}),
        ...fromIn(options.from),
      }),
    );
  }

  async get(port: PortId): Promise<PublicPort> {
    return portOut(await this.wire.unary("Port", "Get", { port: inward("port", port) }));
  }

  async list(options: { range?: RangeName; machine?: MachineId } & Matching = {}): Promise<PublicPort[]> {
    const request: W = matching(options);
    if (options.range !== undefined) request["range"] = options.range;
    if (options.machine !== undefined) request["machine"] = inward("machine", options.machine);
    return ((await this.wire.unary("Port", "List", request))["ports"] ?? []).map(portOut);
  }

  update = async (port: Ref<PublicPort>, as: Described): Promise<PublicPort> =>
    portOut(await this.wire.unary("Port", "Update", { port: inward("port", ref(port)), ...describing(as) }));

  async point(port: Ref<PublicPort>, to: { machine: Ref<Machine>; net: string; port: number } | undefined): Promise<PublicPort> {
    return portOut(await this.wire.unary("Port", "Point", { port: inward("port", ref(port)), ...(to !== undefined ? { to: targetIn(to) } : {}) }));
  }

  async allow(port: Ref<PublicPort>, from: readonly string[] | undefined): Promise<PublicPort> {
    return portOut(await this.wire.unary("Port", "Allow", { port: inward("port", ref(port)), ...fromIn(from) }));
  }

  async release(port: Ref<PublicPort>): Promise<void> {
    await this.wire.unary("Port", "Release", { port: inward("port", ref(port)) });
  }
}

function sshKeyOut(wire: W): SshKey {
  return {
    ...described(wire),
    id: outward("sshKey", wire["id"]),
    key: wire["key"],
    fingerprint: wire["fingerprint"],
    ...(Array.isArray(wire["users"]) && wire["users"].length > 0 ? { users: list(wire["users"]) } : {}),
    made: time(wire["made"]),
  };
}

function gatewayOut(wire: W): SshGateway {
  return {
    ...described(wire),
    id: outward("gateway", wire["id"]),
    range: wire["range"],
    address: wire["address"],
    port: wire["port"],
    held: wire["held"],
    ...(present(wire, "to") && wire["to"] !== "" ? { to: outward("machine", wire["to"]) } : {}),
    ...fromOut(wire),
    hostKey: { key: wire["host_key"]?.["key"] ?? "", fingerprint: wire["host_key"]?.["fingerprint"] ?? "" },
    keys: (wire["keys"] ?? []).map(sshKeyOut),
    made: time(wire["made"]),
  };
}

export class Gateways$ implements Gateways {
  constructor(private readonly wire: Wire) {}

  async create(
    options: {
      range: RangeName;
      address?: string;
      port?: number | { from: number; to: number };
      to?: Ref<OciMachine>;
      from?: readonly string[];
      keys?: readonly { key: string; users?: readonly string[]; name?: string }[];
    } & Described,
  ): Promise<SshGateway> {
    return gatewayOut(
      await this.wire.unary("Gateway", "Create", {
        ...describing(options),
        range: options.range,
        ...(options.address !== undefined ? { address: options.address } : {}),
        ...portsIn(options.port),
        ...(options.to !== undefined ? { to: inward("machine", ref(options.to)) } : {}),
        ...fromIn(options.from),
        keys: (options.keys ?? []).map((key) => ({ key: key.key, users: [...(key.users ?? [])], ...(key.name !== undefined ? { name: key.name } : {}) })),
      }),
    );
  }

  async get(gateway: GatewayId): Promise<SshGateway> {
    return gatewayOut(await this.wire.unary("Gateway", "Get", { gateway: inward("gateway", gateway) }));
  }

  async list(options: { range?: RangeName; machine?: MachineId } & Matching = {}): Promise<SshGateway[]> {
    const request: W = matching(options);
    if (options.range !== undefined) request["range"] = options.range;
    if (options.machine !== undefined) request["machine"] = inward("machine", options.machine);
    return ((await this.wire.unary("Gateway", "List", request))["gateways"] ?? []).map(gatewayOut);
  }

  update = async (gateway: Ref<SshGateway>, as: Described): Promise<SshGateway> =>
    gatewayOut(await this.wire.unary("Gateway", "Update", { gateway: inward("gateway", ref(gateway)), ...describing(as) }));

  async point(gateway: Ref<SshGateway>, to: Ref<OciMachine> | undefined): Promise<SshGateway> {
    return gatewayOut(await this.wire.unary("Gateway", "Point", { gateway: inward("gateway", ref(gateway)), ...(to !== undefined ? { to: inward("machine", ref(to)) } : {}) }));
  }

  async allow(gateway: Ref<SshGateway>, from: readonly string[] | undefined): Promise<SshGateway> {
    return gatewayOut(await this.wire.unary("Gateway", "Allow", { gateway: inward("gateway", ref(gateway)), ...fromIn(from) }));
  }

  async authorize(gateway: Ref<SshGateway>, key: string, options: { users?: readonly string[] } & Described = {}): Promise<SshKey> {
    return sshKeyOut(
      await this.wire.unary("Gateway", "Authorize", { gateway: inward("gateway", ref(gateway)), key, users: [...(options.users ?? [])], ...describing(options) }),
    );
  }

  async revoke(gateway: Ref<SshGateway>, key: SshKeyId): Promise<void> {
    await this.wire.unary("Gateway", "Revoke", { gateway: inward("gateway", ref(gateway)), key: inward("sshKey", key) });
  }

  async remove(gateway: Ref<SshGateway>): Promise<void> {
    await this.wire.unary("Gateway", "Remove", { gateway: inward("gateway", ref(gateway)) });
  }
}

function hostOut(wire: W): Host {
  const dns: W = wire["dns"] ?? {};
  return {
    ...described(wire),
    id: outward("host", wire["id"]),
    hostname: wire["hostname"],
    mode: word(wire["mode"], "mode") as HostMode,
    to: { machine: outward("machine", wire["to"]["machine"]), port: wire["to"]["port"] },
    ...(present(wire, "certificate") && wire["certificate"] !== "" ? { certificate: outward("certificate", wire["certificate"]) } : {}),
    ...fromOut(wire),
    ...(present(wire, "proxy_protocol") ? { proxyProtocol: Boolean(wire["proxy_protocol"]) } : {}),
    dns: present(dns, "cluster")
      ? { by: "cluster", zone: outward("zone", dns["cluster"]["zone"]) }
      : { by: "owner", addresses: list(dns["owner"]?.["addresses"]) },
    ready: Boolean(wire["ready"]),
  };
}

function certificateChoice(certificate: Ref<Certificate> | { issuer: IssuerName }): W {
  if (typeof certificate === "object" && "issuer" in certificate && !("id" in certificate)) return { issuer: certificate.issuer };
  return { certificate: inward("certificate", ref(certificate as Ref<Certificate>)) };
}

export class Hosts$ implements Hosts {
  constructor(private readonly wire: Wire) {}

  async create(
    options: {
      hostname: string;
      mode?: HostMode;
      to: { machine: Ref<Machine>; port: number };
      certificate?: Ref<Certificate> | { issuer: IssuerName };
      from?: readonly string[];
      proxyProtocol?: boolean;
      wakes?: boolean;
    } & Described,
  ): Promise<Host> {
    if (options.wakes !== undefined) throw notInApi("wakes of host.create");
    return hostOut(
      await this.wire.unary("Host", "Create", {
        ...describing(options),
        hostname: options.hostname,
        ...(options.mode !== undefined ? { mode: enumValue(options.mode, "mode") } : {}),
        to: { machine: inward("machine", ref(options.to.machine)), port: options.to.port },
        ...(options.certificate !== undefined ? { certificate: certificateChoice(options.certificate) } : {}),
        ...fromIn(options.from),
        ...(options.proxyProtocol !== undefined ? { proxy_protocol: options.proxyProtocol } : {}),
      }),
    );
  }

  async get(host: HostId): Promise<Host> {
    return hostOut(await this.wire.unary("Host", "Get", { host: inward("host", host) }));
  }

  async list(options: { machine?: MachineId; certificate?: CertificateId } & Matching = {}): Promise<Host[]> {
    const request: W = matching(options);
    if (options.machine !== undefined) request["machine"] = inward("machine", options.machine);
    if (options.certificate !== undefined) request["certificate"] = inward("certificate", options.certificate);
    return ((await this.wire.unary("Host", "List", request))["hosts"] ?? []).map(hostOut);
  }

  update = async (host: Ref<Host>, as: Described): Promise<Host> =>
    hostOut(await this.wire.unary("Host", "Update", { host: inward("host", ref(host)), ...describing(as) }));

  async point(host: Ref<Host>, to: { machine: Ref<Machine>; port: number }): Promise<Host> {
    return hostOut(await this.wire.unary("Host", "Point", { host: inward("host", ref(host)), to: { machine: inward("machine", ref(to.machine)), port: to.port } }));
  }

  async certify(host: Ref<Host>, certificate: Ref<Certificate> | { issuer: IssuerName }): Promise<Host> {
    return hostOut(await this.wire.unary("Host", "Certify", { host: inward("host", ref(host)), certificate: certificateChoice(certificate) }));
  }

  async allow(host: Ref<Host>, from: readonly string[] | undefined): Promise<Host> {
    return hostOut(await this.wire.unary("Host", "Allow", { host: inward("host", ref(host)), ...fromIn(from) }));
  }

  async proxyProtocol(host: Ref<Host>, on: boolean): Promise<Host> {
    return hostOut(await this.wire.unary("Host", "ProxyProtocol", { host: inward("host", ref(host)), on }));
  }

  async ready(host: Ref<Host>): Promise<Host> {
    return hostOut(await this.wire.unary("Host", "Ready", { host: inward("host", ref(host)) }));
  }

  async remove(host: Ref<Host>): Promise<void> {
    await this.wire.unary("Host", "Remove", { host: inward("host", ref(host)) });
  }
}

function recordOut(wire: W): DnsRecord {
  return { name: wire["name"], kind: word(wire["kind"], "record_kind") as RecordKind, values: list(wire["values"]), ttl: wire["ttl"], by: word(wire["by"], "by") as "cluster" | "caller" };
}

function zoneOut(wire: W): Zone {
  return {
    ...described(wire),
    id: outward("zone", wire["id"]),
    domain: wire["domain"],
    nameServers: list(wire["name_servers"]),
    delegated: Boolean(wire["delegated"]),
    records: (wire["records"] ?? []).map(recordOut),
  };
}

export class Zones$ implements Zones {
  constructor(private readonly wire: Wire) {}

  async create(options: { domain: string } & Described): Promise<Zone> {
    return zoneOut(await this.wire.unary("Zone", "Create", { domain: options.domain, ...describing(options) }));
  }

  async get(zone: ZoneId): Promise<Zone> {
    return zoneOut(await this.wire.unary("Zone", "Get", { zone: inward("zone", zone) }));
  }

  async list(options: Matching = {}): Promise<Zone[]> {
    return ((await this.wire.unary("Zone", "List", matching(options)))["zones"] ?? []).map(zoneOut);
  }

  update = async (zone: Ref<Zone>, as: Described): Promise<Zone> =>
    zoneOut(await this.wire.unary("Zone", "Update", { zone: inward("zone", ref(zone)), ...describing(as) }));

  async set(zone: Ref<Zone>, record: Omit<DnsRecord, "by">): Promise<Zone> {
    return zoneOut(
      await this.wire.unary("Zone", "Set", {
        zone: inward("zone", ref(zone)),
        name: record.name,
        kind: enumValue(record.kind, "record_kind"),
        values: [...record.values],
        ttl: record.ttl,
      }),
    );
  }

  async unset(zone: Ref<Zone>, name: string, kind: RecordKind): Promise<Zone> {
    return zoneOut(await this.wire.unary("Zone", "Unset", { zone: inward("zone", ref(zone)), name, kind: enumValue(kind, "record_kind") }));
  }

  async remove(zone: Ref<Zone>): Promise<void> {
    await this.wire.unary("Zone", "Remove", { zone: inward("zone", ref(zone)) });
  }
}

function issuerOut(wire: W): Issuer {
  if (present(wire, "ca") || wire["kind"] === "ca") {
    const ca = wire["ca"] ?? wire;
    return { name: ca["name"], kind: "ca", days: ca["days"] ?? 90 };
  }
  const acme = wire["acme"] ?? wire;
  return {
    name: acme["name"],
    kind: "acme",
    directory: acme["directory"],
    ...(present(acme, "email") && acme["email"] !== "" ? { email: acme["email"] } : {}),
    challenge: word(acme["challenge"], "challenge") as "http-01" | "dns-01",
  };
}

export class Issuers$ implements Issuers {
  constructor(private readonly wire: Wire) {}

  async get(issuer: IssuerName): Promise<Issuer> {
    const answer = await this.wire.unary("Issuer", "Get", { issuer });
    return issuerOut(answer["issuer"] ?? answer);
  }

  async list(): Promise<{ issuers: Issuer[]; default?: IssuerName }> {
    const answer = await this.wire.unary("Issuer", "List", {});
    return { issuers: (answer["issuers"] ?? []).map(issuerOut), ...(present(answer, "default") && answer["default"] !== "" ? { default: answer["default"] } : {}) };
  }
}

function certificateOut(wire: W): Certificate {
  return {
    ...described(wire),
    id: outward("certificate", wire["id"]),
    hostnames: list(wire["hostnames"]),
    source:
      wire["source"] === "secrets"
        ? { kind: "secrets", certificate: secretRefOut(wire["secrets"]["certificate"]), key: secretRefOut(wire["secrets"]["key"]) }
        : { kind: "issuer", issuer: wire["issuer"]?.["issuer"] ?? "" },
    state: word(wire["state"], "state") as Certificate["state"],
    ...(present(wire, "why") && wire["why"] !== "" ? { why: wire["why"] } : {}),
    ...(present(wire, "expires") ? { expires: time(wire["expires"]) } : {}),
  };
}

export class Certificates$ implements Certificates {
  constructor(private readonly wire: Wire) {}

  async given(options: { certificate: SecretRef; key: SecretRef } & Described): Promise<Certificate> {
    return certificateOut(
      await this.wire.unary("Certificate", "Given", { ...describing(options), certificate: secretRefIn(options.certificate), key: secretRefIn(options.key) }),
    );
  }

  async issue(options: { hostnames: readonly string[]; issuer: IssuerName } & Described): Promise<Certificate> {
    return certificateOut(await this.wire.unary("Certificate", "Issue", { ...describing(options), hostnames: [...options.hostnames], issuer: options.issuer }));
  }

  async get(certificate: CertificateId): Promise<Certificate> {
    return certificateOut(await this.wire.unary("Certificate", "Get", { certificate: inward("certificate", certificate) }));
  }

  async list(options: { issuer?: IssuerName; covering?: string } & Matching = {}): Promise<Certificate[]> {
    const request: W = matching(options);
    if (options.issuer !== undefined) request["issuer"] = options.issuer;
    if (options.covering !== undefined) request["covering"] = options.covering;
    return ((await this.wire.unary("Certificate", "List", request))["certificates"] ?? []).map(certificateOut);
  }

  update = async (certificate: Ref<Certificate>, as: Described): Promise<Certificate> =>
    certificateOut(await this.wire.unary("Certificate", "Update", { certificate: inward("certificate", ref(certificate)), ...describing(as) }));

  async ready(certificate: Ref<Certificate>): Promise<Certificate> {
    const ready = certificateOut(await this.wire.unary("Certificate", "Ready", { certificate: inward("certificate", ref(certificate)) }));
    if (ready.state === "failed") {
      throw new VirtaxError({ class: "unavailable", code: "not-issued", proposed: true, message: ready.why ?? "the issuer would not give the certificate" });
    }
    return ready;
  }

  async renew(certificate: Ref<Certificate>): Promise<Certificate> {
    return certificateOut(await this.wire.unary("Certificate", "Renew", { certificate: inward("certificate", ref(certificate)) }));
  }

  async remove(certificate: Ref<Certificate>): Promise<void> {
    await this.wire.unary("Certificate", "Remove", { certificate: inward("certificate", ref(certificate)) });
  }
}
