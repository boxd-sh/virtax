import type { Cancel } from "../common.js";
import type { Client } from "../client.js";
import type { Disk } from "../disk.js";
import type { Point } from "../point.js";
import { Access$, Cluster$, Events$, GuestServices$, HostServices$, Nodes$, Plugins$ } from "./cluster.js";
import { Certificates$, Gateways$, Hosts$, Issuers$, Ports$, Ranges$, Zones$ } from "./ingress.js";
import { Machines$ } from "./machines.js";
import { Points$ } from "./points.js";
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
  readonly guestService: GuestServices$;
  readonly hostService: HostServices$;
  readonly plugin: Plugins$;
  readonly access: Access$;
  readonly node: Nodes$;
  readonly cluster: Cluster$;
  readonly events: Events$;

  constructor(private readonly wire: Wire) {
    this.machine = new Machines$(wire);
    this.network = new Networks$(wire, this.machine);
    this.disk = new Disks$(wire);
    this.image = new Images$(wire, this.disk);
    this.point = new Points$(wire);
    this.range = new Ranges$(wire);
    this.port = new Ports$(wire);
    this.gateway = new Gateways$(wire);
    this.host = new Hosts$(wire);
    this.zone = new Zones$(wire);
    this.issuer = new Issuers$(wire);
    this.certificate = new Certificates$(wire);
    this.secret = new Secrets$(wire);
    this.guestService = new GuestServices$(wire);
    this.hostService = new HostServices$(wire);
    this.plugin = new Plugins$();
    this.access = new Access$(wire);
    this.node = new Nodes$(wire, this.machine);
    this.cluster = new Cluster$(wire);
    this.events = new Events$(wire);
  }

  async waitForReady<Thing extends Disk | Point>(thing: Thing, _options?: Cancel): Promise<Thing> {
    if (thing.id.startsWith("dsk_")) return diskOut(await this.disk.readyRaw((thing as Disk).id)) as Thing;
    return (await this.point.ready((thing as Point).id)) as Thing;
  }

  async close(): Promise<void> {
    this.wire.close();
  }
}
