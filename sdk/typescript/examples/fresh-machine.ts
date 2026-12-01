import { GiB, connect } from "@virtax/sdk";

const client = await connect({ endpoint: "api.virtax.example" });
const { device } = client.machine;

const customerNetwork = await client.network.create({ name: "customer 1" });
const anotherNetwork = await client.network.create({ name: "nested network maybe?" });

const additionalDisk = await client.disk.create({ name: "ai data", size: GiB(100) });

const store = await client.secret.createStore({
  name: "api secrets",
  secrets: { DATABASE_URL: "postgres://...", STRIPE_KEY: "sk_live_..." },
});

export const simple = await client.machine.create({
  name: "simple",
  cpus: 1,
  memory: GiB(1),
  from: await client.image.oci("docker.io/library/nginx:1.29"),
});

export const machine = await client.machine.create({
  name: "demo machine",
  cpus: 4,
  memory: GiB(8),
  most: { cpus: 16, memory: GiB(64) },

  from: await client.image.oci("customer.registry.eu/api:2.4"),

  command: ["/app/server"],
  args: ["--port", "8080"],
  workdir: "/app",
  user: "app",
  whenItEnds: "restart-on-failure",

  env: {
    LOG_LEVEL: "info",
    PAYMENTS_KEY: client.secret.ref(store, "STRIPE_KEY"),
  },
  envFrom: [store],
  files: [{ path: "/run/secrets/db", secret: client.secret.ref(store, "DATABASE_URL"), mode: 0o400, user: "app" }],

  services: [{ service: "metrics", config: { interval: "10s", labels: { tier: "api" } } }],

  devices: [
    device.block({ name: "data", disk: additionalDisk, mountAt: "/data" }),

    device.net({ name: "main", network: customerNetwork }),
    device.net({ name: "inner", network: anotherNetwork, egress: false, ip: "10.232.4.98" }),
  ],
});
