import { GiB, VirtaxError, type Machine, type Network, type OciMachine, type OciPoint, type PublicPort, type PublicRange } from "virtax";
import { Made, onInterrupt } from "./made.js";
import { api, describeFailure, reach, shown, watchCalls } from "./reach.js";

function say(line: string): void {
  process.stdout.write(`${line}\n`);
}

const target = api();
const calls = watchCalls();
const made = new Made(calls);
const seconds = Number(process.env["VIRTAX_TRY_TIMEOUT"] ?? 120);
const image = process.env["VIRTAX_TRY_IMAGE"] ?? "docker.io/library/nginx:1.29";
const worker = process.env["VIRTAX_TRY_OPERATE"];
const keep = process.env["VIRTAX_TRY_KEEP"] === "1";

say(`examples: ${shown(target)}, ${target.key === undefined ? "no API key" : "with an API key"}, ${seconds}s for each`);

const sdkCall = new WeakMap<object, string>();

function noted(error: unknown, path: string): void {
  if (error && typeof error === "object" && !sdkCall.has(error)) sdkCall.set(error, path);
}

function watched<T extends object>(thing: T, path: string): T {
  return new Proxy(thing, {
    get(object, property, receiver) {
      const value = Reflect.get(object, property, receiver);
      const name = `${path}.${String(property)}`;
      if (typeof value === "function") {
        return (...args: unknown[]) => {
          let result: unknown;
          try {
            result = value.apply(object, args);
          } catch (error) {
            noted(error, name);
            throw error;
          }
          if (result instanceof Promise) return result.catch((error: unknown) => (noted(error, name), Promise.reject(error)));
          if (result && typeof result === "object" && Symbol.asyncIterator in result) {
            const iterable = result as AsyncIterable<unknown>;
            return {
              [Symbol.asyncIterator]() {
                const iterator = iterable[Symbol.asyncIterator]();
                return {
                  next: () => iterator.next().catch((error: unknown) => (noted(error, name), Promise.reject(error))),
                  return: (value?: unknown) => iterator.return?.(value) ?? Promise.resolve({ value, done: true as const }),
                };
              },
            };
          }
          return result;
        };
      }
      if (value && typeof value === "object" && typeof property === "string" && !Array.isArray(value)) return watched(value, name);
      return value;
    },
  });
}

type Outcome = { ran: true; value: unknown } | { ran: false };

const results: { name: string; ok: boolean }[] = [];

function quiet<T>(run: () => Promise<T>): Promise<T> {
  if (process.env["VIRTAX_TRY_VERBOSE"] === "1") return run();
  const log = console.log;
  console.log = () => {};
  return run().finally(() => {
    console.log = log;
  });
}

async function attempt<T>(name: string, run: () => Promise<T>, limit = seconds): Promise<T | undefined> {
  made.example = name.startsWith("setup") ? "setup" : name;
  const before = new Set(calls.pending.keys());
  calls.answered = undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const outcome = await Promise.race([
    quiet(run).then(
      (value): Outcome => ({ ran: true, value }),
      (error: unknown): Outcome & { error?: unknown } => ({ ran: false, error }) as Outcome,
    ),
    new Promise<"timeout">((resolve) => {
      timer = setTimeout(() => resolve("timeout"), limit * 1000);
    }),
  ]);
  clearTimeout(timer);
  if (outcome === "timeout") {
    const waiting = [...calls.pending.keys()].filter((operation) => !before.has(operation));
    say(`stuck ${name}: nothing came back after ${limit}s${waiting.length ? `; waiting for ${waiting.join(", ")}` : ""}`);
    results.push({ name, ok: false });
    return undefined;
  }
  if (outcome.ran) {
    say(`ok    ${name}`);
    results.push({ name, ok: true });
    return outcome.value as T;
  }
  const error = (outcome as { error?: unknown }).error;
  const at = error && typeof error === "object" ? sdkCall.get(error) : undefined;
  const operation = error instanceof VirtaxError ? calls.failedAt.get(error) : undefined;
  const where = [at, operation ?? (error instanceof VirtaxError ? (calls.answered ? `after ${calls.answered} answered` : "no call made") : undefined)].filter(Boolean).join(" -> ");
  say(`fail  ${name}${where ? ` at ${where}` : ""}: ${describeFailure(error)}`);
  results.push({ name, ok: false });
  return undefined;
}

function skip(name: string, why: string): void {
  say(`skip  ${name}: ${why}`);
}

const client = await reach(target).catch((error: unknown) => {
  say(`fail  connect: ${describeFailure(error)}`);
  process.exit(1);
});
const sdk = watched(client, "client");
const cleanUp = () => (keep ? Promise.resolve(say("keep  what the examples made (VIRTAX_TRY_KEEP=1)")) : made.cleanUp(client, say));
onInterrupt(cleanUp, made, say);
process.on("unhandledRejection", (error) => {
  say(`error ${describeFailure(error)}: removing what was made`);
  void cleanUp().finally(() => process.exit(made.exitCode() || 70));
});
process.on("uncaughtException", (error) => {
  say(`error ${describeFailure(error)}: removing what was made`);
  void cleanUp().finally(() => process.exit(made.exitCode() || 70));
});

const network = await attempt("setup: a network", () => sdk.network.create({ name: "network", labels: { try: "examples" } }));

async function machine(name: string): Promise<OciMachine | undefined> {
  if (!network) {
    skip(`setup: machine ${name}`, "there is no network");
    return undefined;
  }
  return attempt(`setup: machine ${name}`, async () =>
    sdk.machine.create({
      name,
      labels: { try: "examples" },
      cpus: 1,
      memory: GiB(1),
      most: { cpus: 8, memory: GiB(16) },
      from: await sdk.image.oci(image),
      devices: [sdk.machine.device.net({ name: "main", network: network as Network })],
    }),
  );
}

function needs(name: string, ...things: unknown[]): boolean {
  if (things.every((thing) => thing !== undefined)) return true;
  skip(name, "what it needs could not be made");
  return false;
}

await attempt("fresh-machine", () => import("../examples/fresh-machine.js"));

const access = await import("../examples/access.js");
await attempt("access.program", () => access.program());
await attempt("access.tool", () => access.tool(), Math.min(seconds, 15));

const { windows } = await import("../examples/efi.js");
if (needs("efi.windows", network)) await attempt("efi.windows", () => windows(sdk, network!));

const forks = await import("../examples/fork.js");
const source = await machine("fork source");
let forked: OciMachine | undefined;
if (needs("fork.fork", source, network)) forked = await attempt("fork.fork", () => forks.fork(sdk, source!, network!));
if (needs("fork.forkAll", source, network)) await attempt("fork.forkAll", () => forks.forkAll(sdk, source!, network!));
if (needs("fork.bootACopy", source, network)) await attempt("fork.bootACopy", () => forks.bootACopy(sdk, source!, network!));

const { withMetrics } = await import("../examples/guest-service.js");
if (needs("guest-service.withMetrics", source)) await attempt("guest-service.withMetrics", () => withMetrics(sdk, source!));

const { sleepAndWake } = await import("../examples/hibernate.js");
const sleeper = await machine("sleeper");
if (needs("hibernate.sleepAndWake", sleeper)) await attempt("hibernate.sleepAndWake", () => sleepAndWake(sdk, sleeper as Machine));

const hosted = await import("../examples/host-service.js");
await attempt("host-service.metadataService", () => hosted.metadataService(sdk));
await attempt("host-service.whoIsCalling", () => hosted.whoIsCalling("10.232.0.2"));

const { byId } = await import("../examples/ids.js");
if (needs("ids.byId", network)) await attempt("ids.byId", () => byId(sdk, network!));

const ingress = await import("../examples/ingress.js");
const ranges = await attempt("ingress.ranges", () => ingress.ranges(sdk));
let port: PublicPort | undefined;
if (needs("ingress.ports", source, ranges)) {
  await attempt("ingress.ports", () => ingress.ports(sdk, source!, (ranges as { ports: PublicRange }).ports));
  [port] = (await (async () => sdk.port.list({ machine: source!.id }))().catch(() => [])) as PublicPort[];
}
if (needs("ingress.cutOver", port, forked)) await attempt("ingress.cutOver", () => ingress.cutOver(sdk, port!, forked!));
if (needs("ingress.onlyTheOffice", port)) await attempt("ingress.onlyTheOffice", () => ingress.onlyTheOffice(sdk, port!));
if (needs("ingress.customDomain", source)) await attempt("ingress.customDomain", () => ingress.customDomain(sdk, source!));
if (needs("ingress.website", source)) {
  const hostname = process.env["VIRTAX_TRY_HOSTNAME"] ?? "www.try.virtax.example";
  await attempt("ingress.website", () => ingress.website(sdk, source!, hostname, { issuer: process.env["VIRTAX_TRY_ISSUER"] ?? "letsencrypt-http" }));
}
const fixtures = `${import.meta.dir}/../../../control/bin/tests/fixtures`;
await attempt("ingress.certificates", () =>
  ingress.certificates(sdk, { certificate: process.env["VIRTAX_TRY_CERTIFICATE"] ?? `${fixtures}/certificate.pem`, key: process.env["VIRTAX_TRY_KEY"] ?? `${fixtures}/key.pem` }),
);

const { lookInside } = await import("../examples/inside.js");
if (needs("inside.lookInside", source)) await attempt("inside.lookInside", () => lookInside(sdk, source!));

const { operate } = await import("../examples/operate.js");
if (worker && needs("operate", network)) await attempt("operate", () => operate(sdk, worker, network!, { image, leave: process.env["VIRTAX_TRY_LEAVE"] === "1" }));
else if (!worker) skip("operate", "it drains a worker and undrains it; set VIRTAX_TRY_OPERATE=<worker> to run it on that worker, and VIRTAX_TRY_LEAVE=1 to have the worker leave in place of the undrain");

const { rollback } = await import("../examples/rollback.js");
const current = await machine("rollback");
const earlier = current ? await attempt("setup: a point of rollback", () => sdk.machine.capture(current)) : undefined;
if (needs("rollback", current, earlier)) await attempt("rollback", () => rollback(sdk, current!, earlier as OciPoint));

const template = await import("../examples/template.js");
let point: OciPoint | undefined;
if (needs("template.makeTemplate", network)) point = await attempt("template.makeTemplate", () => template.makeTemplate(sdk, image, network!));
let warm: OciMachine | undefined;
if (needs("template.fromTemplate", point, network)) warm = await attempt("template.fromTemplate", () => template.fromTemplate(sdk, point!, "warm", network!));
if (needs("template.bake", warm, network)) await attempt("template.bake", () => template.bake(sdk, warm!, network!));

await cleanUp();

const ran = results.filter((result) => result.ok).length;
say(`\n${ran} of ${results.length} ran to the end`);
await client.close();
process.exit(made.exitCode());
