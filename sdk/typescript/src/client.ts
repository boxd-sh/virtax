import { Client$ } from "./internal/client.js";
import { Wire } from "./internal/wire.js";
import { VirtaxError } from "./errors.js";
import type { Access } from "./access.js";
import type { Cancel } from "./common.js";
import type { Disk, Disks } from "./disk.js";
import type { Images } from "./image.js";
import type { Licenses } from "./license.js";
import type { Zones } from "./dns.js";
import type { Events } from "./events.js";
import type { Gateways } from "./gateway.js";
import type { Hosts, Ports, Ranges } from "./ingress.js";
import type { Machines } from "./machine.js";
import type { Networks } from "./network.js";
import type { Cluster, Nodes } from "./node.js";
import type { Point, Points } from "./point.js";
import type { RegistryCredentials } from "./registry.js";
import type { Secrets } from "./secret.js";
import type { GuestServices, HostServices } from "./services.js";
import type { Certificates, Issuers } from "./tls.js";
import type { UsageReports } from "./usage.js";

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
  readonly registryCredential: RegistryCredentials;

  readonly guestService: GuestServices;
  readonly hostService: HostServices;

  readonly access: Access;

  readonly node: Nodes;
  readonly cluster: Cluster;
  readonly events: Events;

  readonly license: Licenses;
  readonly usageReports: UsageReports;

  /** Waits until a disk or a point is ready and answers it as it is then. A point that can never become ready ends the wait with `point-failed` and why. There is no deadline: give `signal` to stop waiting. */
  waitForReady<Thing extends Disk | Point>(thing: Thing, options?: Cancel): Promise<Thing>;

  close(): Promise<void>;
}

export interface ConnectOptions {
  /** The API: `https://` and its name, or the cluster's own name or a control node's address. `VIRTAX_API` when not given, as vx reads it. */
  endpoint?: string;
  /** An API key's secret that proves the caller. `VIRTAX_API_KEY` when neither this nor `session` is given, as vx reads it. */
  apiKey?: string;
  session?: string;
}

function variable(name: "VIRTAX_API" | "VIRTAX_API_KEY"): string | undefined {
  const value = typeof process === "undefined" ? undefined : process.env[name];
  return value === undefined || value === "" ? undefined : value;
}

/**
 * Connects to the control API. What is not given is read where vx reads it: the API from `VIRTAX_API` and the key
 * from `VIRTAX_API_KEY`, each only when it is set and not empty; what the call gives wins. With no API given or set
 * it fails at once, `invalid`, and calls nothing.
 */
export async function connect(options: ConnectOptions = {}): Promise<Client> {
  const endpoint = options.endpoint ?? variable("VIRTAX_API");
  if (endpoint === undefined) {
    throw new VirtaxError({ class: "invalid", code: "no-api", proposed: true, message: "no API was given, and VIRTAX_API is not set" });
  }
  const wire = new Wire(endpoint, options.apiKey ?? options.session ?? variable("VIRTAX_API_KEY"));
  await wire.open();
  return new Client$(wire);
}
