import type { Certificate, Client, IssuerName, Machine, PublicPort, PublicRange } from "@virtax/sdk";

export async function ranges(client: Client): Promise<{ hosts: PublicRange; ports: PublicRange }> {
  const all = await client.range.list();
  const hosts = all.find((r) => r.use === "hosts");
  const ports = all.find((r) => r.use === "ports");
  if (!hosts || !ports) throw new Error("the configuration has no range for hosts, or none for ports");
  return { hosts, ports };
}

export async function ports(client: Client, machine: Machine, range: PublicRange): Promise<string[]> {
  const to = { machine, net: "main", port: 5432 };
  const base = { name: "postgres", range: range.name, protocol: "tcp" as const, to };
  const exact = await client.port.allocate({ ...base, address: "198.51.100.7", port: 5432 });
  const anyAddress = await client.port.allocate({ ...base, port: 5432 });
  const inSpan = await client.port.allocate({ ...base, address: "198.51.100.7", port: { from: 30000, to: 30999 } });
  const any = await client.port.allocate(base);
  return [exact, anyAddress, inSpan, any].map((p) => `${p.address}:${p.port}`);
}

export async function cutOver(client: Client, port: PublicPort, fork: Machine): Promise<void> {
  await client.port.point(port, { machine: fork, net: "main", port: 5432 });
}

export async function onlyTheOffice(client: Client, port: PublicPort): Promise<void> {
  await client.port.allow(port, ["192.0.2.0/24"]);
}

export async function customDomain(client: Client, machine: Machine): Promise<void> {
  const zone = await client.zone.create({ domain: "shop.customer.example" });
  console.log("in customer.example, add NS records for shop to:", zone.nameServers.join(", "));
  await client.host.create({ hostname: "shop.customer.example", to: { machine, port: 8080 } });
  await client.host.create({ hostname: "*.shop.customer.example", mode: "pass", to: { machine, port: 8443 }, proxyProtocol: true });
}

export async function website(client: Client, machine: Machine, hostname: string, certificate: Certificate | { issuer: IssuerName }): Promise<void> {
  const host = await client.host.create({ hostname, mode: "http", to: { machine, port: 8080 }, certificate, wakes: true });

  if (host.dns.by === "owner") console.log(`point ${hostname} at ${host.dns.addresses.join(", ")}`);

  const ready = await client.host.ready(host);
  console.log(ready.hostname, ready.certificate);

  await client.machine.setIdle(machine, { hibernateAfter: 15 * 60, wakeOnConnection: true });
}

export async function certificates(client: Client): Promise<Certificate[]> {
  const tls = await client.secret.createStore({
    name: "tls",
    secrets: { "example-com.crt": "-----BEGIN CERTIFICATE-----...", "example-com.key": "-----BEGIN PRIVATE KEY-----..." },
  });
  const mine = await client.certificate.given({
    name: "example.com",
    certificate: client.secret.ref(tls, "example-com.crt"),
    key: client.secret.ref(tls, "example-com.key"),
  });

  const internal = await client.certificate.issue({ hostnames: ["db.internal.example"], issuer: "internal" });

  const zone = await client.zone.create({ domain: "apps.example.com" });
  console.log("delegate apps.example.com with NS records to", zone.nameServers);
  const wildcard = await client.certificate.issue({ hostnames: ["*.apps.example.com", "apps.example.com"], issuer: "letsencrypt-dns", labels: { team: "platform" }, tags: ["wildcard"] });
  await client.certificate.ready(wildcard);
  console.log(await client.certificate.list({ covering: "anything.apps.example.com" }));

  const { default: fallback } = await client.issuer.list();
  console.log("hosts that name no certificate get one from", fallback);

  return [mine, internal, wildcard];
}
