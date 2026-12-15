import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { hostServiceRuntime, serveGuestService, VirtaxError, type Hook, type HostServiceRuntime, type Json } from "virtax";
import { serviceIn } from "../src/internal/wire.js";

type W = Record<string, any>;

const closing: (() => unknown)[] = [];

afterEach(async () => {
  for (const close of closing.splice(0)) await close();
});

const placed = {
  id: "mch_web1",
  name: "web",
  shape: { cpus: 1, memory: 1 << 30, kind: "KIND_OCI", devices: [{ net: { name: "eth0", network: "net_n1", address: "10.0.0.2", egress: { everything: true } } }] },
  phase: "PHASE_RUNNING",
  wanted: "PHASE_RUNNING",
  on: "worker-1",
};

async function fakeWorker(): Promise<{ socket: string; started: W[] }> {
  const socket = join(mkdtempSync(join(tmpdir(), "hosted-")), "worker.sock");
  const started: W[] = [];
  const server = new grpc.Server();
  server.addService(serviceIn("virtax/cluster/hosted.proto", "virtax.cluster.Hosted") as unknown as grpc.ServiceDefinition, {
    WhoIs: (call: grpc.ServerUnaryCall<W, W>, answer: grpc.sendUnaryData<W>) => {
      if (call.request["address"] === "10.0.0.2") return answer(null, placed);
      answer({ code: grpc.status.NOT_FOUND, details: "no machine on this worker has this address" });
    },
    Call: (call: grpc.ServerDuplexStream<W, W>) => {
      call.on("data", (request: W) => {
        if (request["start"]) started.push(request["start"]);
        if (request["chunk"]) call.write({ bytes: Buffer.concat([Buffer.from("answer to "), Buffer.from(request["chunk"]["bytes"])]) });
      });
      call.on("end", () => call.end());
    },
  });
  await new Promise<void>((resolve, reject) => server.bindAsync(`unix://${socket}`, grpc.ServerCredentials.createInsecure(), (error) => (error ? reject(error) : resolve())));
  closing.push(() => server.forceShutdown());
  return { socket, started };
}

function configFile(config: Json): string {
  const file = join(mkdtempSync(join(tmpdir(), "hosted-config-")), "config.json");
  writeFileSync(file, JSON.stringify(config));
  return file;
}

async function runtime(socket: string): Promise<HostServiceRuntime> {
  const made = await hostServiceRuntime({ args: ["--listen=10.255.0.1:80", `--config=${configFile({ greeting: "hi" })}`, `--worker=${socket}`] });
  closing.push(() => made.close());
  return made;
}

test("a host service learns its address and config from its arguments", async () => {
  const { socket } = await fakeWorker();
  const made = await runtime(socket);
  expect(made.listen).toBe("10.255.0.1:80");
  expect(made.config).toEqual({ greeting: "hi" });
});

test("a host service not started by a worker is told so", async () => {
  const error = await hostServiceRuntime({ args: ["--listen=10.255.0.1"] }).catch((caught: unknown) => caught);
  expect(error).toBeInstanceOf(VirtaxError);
  expect((error as VirtaxError).failure).toMatchObject({ class: "invalid", code: "not-a-host-service" });
});

test("whoIs names the machine that has the address, and nobody for an address no machine has", async () => {
  const { socket } = await fakeWorker();
  const made = await runtime(socket);
  const machine = await made.whoIs("10.0.0.2");
  expect(machine).toMatchObject({ id: "mch_web1", name: "web", on: "worker-1" });
  expect(await made.whoIs("10.0.0.99")).toBeUndefined();
});

test("a call to a guest service of a machine goes through the worker", async () => {
  const { socket, started } = await fakeWorker();
  const made = await runtime(socket);
  const answer = await made.service("mch_web1", "metrics").unary("/metrics.v1.Metrics/Snapshot", new TextEncoder().encode("now"));
  expect(new TextDecoder().decode(answer)).toBe("answer to now");
  expect(started).toEqual([{ machine: "mch_web1", service: "metrics", method: "/metrics.v1.Metrics/Snapshot" }]);
});

test("a guest service is served on the socket init names last, with its contract and its own methods", async () => {
  const socket = join(mkdtempSync(join(tmpdir(), "guest-")), "metrics.sock");
  const told: W[] = [];
  const served = await serveGuestService(
    {
      async init(request) {
        told.push({ init: request });
      },
      async hook(request: { moment: Hook }) {
        told.push({ hook: request.moment });
      },
    },
    { args: ["--verbose", socket], methods: { "/metrics.v1.Metrics/Snapshot": async (request) => new TextEncoder().encode(`snapshot of ${new TextDecoder().decode(request)}`) } },
  );
  closing.push(() => served.close());
  expect(served.socket).toBe(socket);

  const guest = serviceIn("virtax/init/guest.proto", "virtax.init.Guest") as W;
  const client = new grpc.Client(`unix://${socket}`, grpc.credentials.createInsecure());
  closing.push(() => client.close());
  const unary = (method: W, request: unknown, serialize = method["requestSerialize"], deserialize = method["responseDeserialize"]) =>
    new Promise<any>((resolve, reject) => client.makeUnaryRequest(method["path"], serialize, deserialize, request, (error, answer) => (error ? reject(error) : resolve(answer))));

  expect(await unary(guest["Configure"], { config: JSON.stringify({ interval: "1s" }), machine: "mch_web1", why: "WHY_CONFIG_CHANGED" })).toMatchObject({ configured: true });
  expect(await unary(guest["Hook"], { moment: "HOOK_AFTER_WAKE" })).toMatchObject({ done: true });
  const snapshot = await unary(
    { path: "/metrics.v1.Metrics/Snapshot" },
    new TextEncoder().encode("now"),
    (value: Uint8Array) => Buffer.from(value),
    (bytes: Buffer) => new Uint8Array(bytes),
  );
  expect(new TextDecoder().decode(snapshot)).toBe("snapshot of now");
  expect(told).toEqual([{ init: { config: { interval: "1s" }, machine: "mch_web1", why: "config-changed" } }, { hook: "after-wake" }]);
});

test("a guest service started without its socket is told so", async () => {
  const error = await serveGuestService({ async init() {}, async hook() {} }, { args: [] }).catch((caught: unknown) => caught);
  expect((error as VirtaxError).failure).toMatchObject({ class: "invalid", code: "not-a-guest-service" });
});
