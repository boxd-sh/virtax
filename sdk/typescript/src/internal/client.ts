import type { Cancel } from "../common.js";
import type { Client } from "../client.js";
import type { Disk } from "../disk.js";
import type { Point } from "../point.js";
import { Access$, Cluster$, Events$, GuestServices$, HostServices$, Nodes$ } from "./cluster.js";
import { Certificates$, Gateways$, Hosts$, Issuers$, Ports$, Ranges$, Zones$ } from "./ingress.js";
import { Licenses$, UsageReports$ } from "./license.js";
import { Machines$ } from "./machines.js";
import { Points$ } from "./points.js";
import { RegistryCredentials$ } from "./registries.js";
import { Disks$, Images$, Networks$, Secrets$, diskOut } from "./things.js";
import type { Wire } from "./wire.js";

export class Client$ implements Client {
  readonly network: Networks$;
  readonly image: Images$;
  readonly disk: Disks$;
  readonly machine: Machines$;
  readonly point: Points$;
  readonly range: Ranges$;
  readonly port: Ports$;
  readonly gateway: Gateways$;
  readonly host: Hosts$;
  readonly zone: Zones$;
  readonly issuer: Issuers$;
  readonly certificate: Certificates$;
  readonly secret: Secrets$;
  readonly registryCredential: RegistryCredentials$;
  readonly guestService: GuestServices$;
  readonly hostService: HostServices$;
  readonly access: Access$;
  readonly node: Nodes$;
  readonly cluster: Cluster$;
  readonly events: Events$;
  readonly license: Licenses$;
  readonly usageReports: UsageReports$;

  constructor(private readonly wire: Wire) {
    this.machine = new Machines$(wire);
    this.network = new Networks$(wire, this.machine);
    this.disk = new Disks$(wire);
    this.point = new Points$(wire);
    this.image = new Images$(wire, this.disk, this.point);
    this.range = new Ranges$(wire);
    this.port = new Ports$(wire);
    this.gateway = new Gateways$(wire);
    this.host = new Hosts$(wire);
    this.zone = new Zones$(wire);
    this.issuer = new Issuers$(wire);
    this.certificate = new Certificates$(wire);
    this.secret = new Secrets$(wire);
    this.registryCredential = new RegistryCredentials$(wire);
    this.guestService = new GuestServices$(wire);
    this.hostService = new HostServices$(wire);
    this.access = new Access$(wire);
    this.node = new Nodes$(wire, this.machine);
    this.cluster = new Cluster$(wire);
    this.events = new Events$(wire);
    this.license = new Licenses$(wire);
    this.usageReports = new UsageReports$(wire);
  }

  async waitForReady<Thing extends Disk | Point>(thing: Thing, options: Cancel = {}): Promise<Thing> {
    if (thing.id.startsWith("dsk_")) return diskOut(await this.disk.readyRaw((thing as Disk).id, options)) as Thing;
    return (await this.point.ready((thing as Point).id, options)) as Thing;
  }

  async close(): Promise<void> {
    this.wire.close();
  }
}
