import { Client$ } from "./internal/client.js";
import { Wire } from "./internal/wire.js";
import type { Access } from "./access.js";
import type { Cancel } from "./common.js";
import type { Disk, Disks } from "./disk.js";
import type { Images } from "./image.js";
import type { Zones } from "./dns.js";
import type { Events } from "./events.js";
import type { Gateways } from "./gateway.js";
import type { Hosts, Ports, Ranges } from "./ingress.js";
import type { Machines } from "./machine.js";
import type { Networks } from "./network.js";
import type { Cluster, Nodes } from "./node.js";
import type { Plugins } from "./plugin.js";
import type { Point, Points } from "./point.js";
import type { Secrets } from "./secret.js";
import type { GuestServices, HostServices } from "./services.js";
import type { Certificates, Issuers } from "./tls.js";

export interface Client {
  readonly network: Networks;
  readonly image: Images;
  readonly disk: Disks;
  readonly machine: Machines;
  readonly point: Points;

  readonly range: Ranges;
  readonly port: Ports;
  readonly gateway: Gateways;
  readonly host: Hosts;
  readonly zone: Zones;
  readonly issuer: Issuers;
  readonly certificate: Certificates;
  readonly secret: Secrets;

  readonly guestService: GuestServices;
  readonly hostService: HostServices;
  readonly plugin: Plugins;

  readonly access: Access;

  readonly node: Nodes;
  readonly cluster: Cluster;
  readonly events: Events;

  waitForReady<Thing extends Disk | Point>(thing: Thing, options?: Cancel): Promise<Thing>;

  close(): Promise<void>;
}

export interface ConnectOptions {
  endpoint: string;
  apiKey?: string;
  session?: string;
}

export async function connect(options: ConnectOptions): Promise<Client> {
  const wire = new Wire(options.endpoint, options.apiKey ?? options.session);
  await wire.open();
  return new Client$(wire);
}
