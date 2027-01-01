import { afterEach, expect, test } from "bun:test";
import { connect, VirtaxError, type Client } from "virtax";
import { dialWith, waitForLeaderUpTo } from "../src/internal/wire.js";
import { control, type Control } from "../src/testing/control.js";
import type { Handlers } from "../src/testing/fake.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  waitForLeaderUpTo(undefined);
  dialWith(undefined);
  await client?.close();
  await cluster?.close();
  cluster = undefined;
  client = undefined;
});

async function serve(handlers: Handlers = {}): Promise<Client> {
  cluster = await control({ handlers });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  return client;
}

async function refusal(promise: Promise<unknown>): Promise<VirtaxError> {
  const error = await promise.then(
    () => undefined,
    (caught: unknown) => caught,
  );
  expect(error).toBeInstanceOf(VirtaxError);
  return error as VirtaxError;
}

const at = (iso: string) => ({ seconds: Date.parse(iso) / 1000, nanos: 0 });
const named = {
  id: "0123456789abcdef0123456789abcdef",
  licensee: "Example GmbH",
  issued: at("2026-12-01T00:00:00Z"),
  expires: at("2027-12-01T00:00:00Z"),
  grace: 14,
  cluster: "cl_7f3a",
  features: ["FEATURE_USAGE_REPORTS_OPT_OUT"],
  terms: "TERMS_SMALL_COMPANY",
};
const license = {
  id: "0123456789abcdef0123456789abcdef",
  licensee: "Example GmbH",
  issued: new Date("2026-12-01T00:00:00Z"),
  expires: new Date("2027-12-01T00:00:00Z"),
  grace: 14,
  terms: "small-company",
  cluster: "cl_7f3a",
  features: ["usage-reports-opt-out"],
};

test("today's cluster: no license and no id, a text that is not a license not taken, one that may be refused for rules not agreed, none to remove, and no reports sent for want of an id", async () => {
  const c = await serve();
  expect(await c.license.get()).toEqual({ state: "none" });
  expect((await refusal(c.license.install({ text: "hello" }))).failure).toEqual({ class: "invalid", code: "not-taken", why: "not-a-license", message: "the text is not a license this cluster takes" });
  expect((await refusal(c.license.install({ text: "virtax-lic1_AAAA" }))).failure).toMatchObject({ class: "unavailable", code: "rules-not-agreed", needs: 6 });
  expect((await refusal(c.license.remove())).failure).toEqual({ class: "missing", code: "no-license", message: "the cluster has no license" });
  expect(await c.usageReports.get()).toEqual({ sent: false, because: "no-cluster-id" });
});

test("every state of a license reads as the spec writes it, with everything the license names", async () => {
  const answers: object[] = [
    { cluster: "cl_7f3a", valid: { license: named } },
    { cluster: "cl_7f3a", expiring_soon: { license: { ...named, terms: undefined, cluster: undefined, features: [] } } },
    { cluster: "cl_7f3a", grace: { license: named } },
    { cluster: "cl_7f3a", expired: { license: named } },
    { cluster: "cl_7f3a", rejected: { why: "REJECTION_UNKNOWN_KEY" } },
    { cluster: "cl_7f3a", none: {} },
  ];
  let next = 0;
  const c = await serve({ "License.Get": () => answers[next++], "License.Install": () => ({ cluster: "cl_7f3a", valid: { license: named } }), "License.Remove": () => ({ cluster: "cl_7f3a", none: {} }) });
  expect(await c.license.get()).toEqual({ cluster: "cl_7f3a", state: "valid", license } as never);
  expect(await c.license.get()).toEqual({ cluster: "cl_7f3a", state: "expiring-soon", license: { ...license, terms: undefined, cluster: undefined, features: [] } } as never);
  const bare = (await c.license.get()) as { license: object };
  expect(Object.keys((await c.license.get()) as object)).toEqual(["cluster", "state", "license"]);
  expect(bare.license).toEqual(license);
  expect(await c.license.get()).toEqual({ cluster: "cl_7f3a", state: "rejected", why: "unknown-key" });
  expect(await c.license.get()).toEqual({ cluster: "cl_7f3a", state: "none" });
  expect(await c.license.install({ text: "virtax-lic1_AAAA" })).toEqual({ cluster: "cl_7f3a", state: "valid", license } as never);
  expect(await c.license.remove()).toEqual({ cluster: "cl_7f3a", state: "none" });
});

test("an evaluation that names no cluster is rejected as unbound-evaluation", async () => {
  const c = await serve({ "License.Get": () => ({ cluster: "cl_7f3a", rejected: { why: "REJECTION_UNBOUND_EVALUATION" } }) });
  expect(await c.license.get()).toEqual({ cluster: "cl_7f3a", state: "rejected", why: "unbound-evaluation" });
});

test("a license that names no terms and no cluster has neither field", async () => {
  const c = await serve({ "License.Get": () => ({ valid: { license: { ...named, terms: undefined, cluster: undefined } } }) });
  const seen = await c.license.get();
  expect(seen).toEqual({ state: "valid", license: { ...license, terms: undefined, cluster: undefined } } as never);
  expect("cluster" in seen).toBe(false);
  expect("terms" in (seen as { license: object }).license).toBe(false);
  expect("cluster" in (seen as { license: object }).license).toBe(false);
});

test("a usage report reads field for field, with when the last one was sent", async () => {
  const report = {
    format: 1,
    cluster: "cl_7f3a",
    release: "0.1.10",
    commit: "dcfdc2f5",
    sent: at("2026-12-14T20:00:00Z"),
    license: { grace: { id: named.id, licensee: "Example GmbH", features: ["FEATURE_USAGE_REPORTS_OPT_OUT"] } },
    nodes: [{ kind: "NODE_KIND_CONTROL", cpus: 4, memory: 8 * 2 ** 30 }, { kind: "NODE_KIND_WORKER" }, { kind: "NODE_KIND_INGRESS", cpus: 2 }],
    controls: 1,
    workers: 1,
    ingress: 1,
    worker_cpus: 32,
    worker_memory: 128 * 2 ** 30,
    machines: 7,
    machine_cpus: 12,
    machine_memory: 24 * 2 ** 30,
    disks: 9,
    networks: 2,
    points: 3,
  };
  const answers: object[] = [
    { sent: true, because: "BECAUSE_NOT_TURNED_OFF", last: at("2026-12-14T19:00:00Z"), next: report },
    { sent: false, because: "BECAUSE_TURNED_OFF", next: { ...report, license: { rejected: {} } } },
    { sent: true, because: "BECAUSE_NO_OPT_OUT", next: { ...report, license: { none: {} } } },
  ];
  let next = 0;
  const c = await serve({ "UsageReports.Get": () => answers[next++] });
  const said = {
    format: 1,
    cluster: "cl_7f3a",
    release: "0.1.10",
    commit: "dcfdc2f5",
    sent: new Date("2026-12-14T20:00:00Z"),
    license: { state: "grace", id: named.id, licensee: "Example GmbH", features: ["usage-reports-opt-out"] },
    nodes: [{ kind: "control", cpus: 4, memory: 8 * 2 ** 30 }, { kind: "worker" }, { kind: "ingress", cpus: 2 }],
    controls: 1,
    workers: 1,
    ingress: 1,
    workerCpus: 32,
    workerMemory: 128 * 2 ** 30,
    machines: 7,
    machineCpus: 12,
    machineMemory: 24 * 2 ** 30,
    disks: 9,
    networks: 2,
    points: 3,
  };
  const first = await c.usageReports.get();
  expect(first).toEqual({ sent: true, because: "not-turned-off", last: new Date("2026-12-14T19:00:00Z"), next: said } as never);
  expect(Object.keys(first.next!.nodes[1]!)).toEqual(["kind"]);
  const second = await c.usageReports.get();
  expect(second).toEqual({ sent: false, because: "turned-off", next: { ...said, license: { state: "rejected" } } } as never);
  expect("last" in second).toBe(false);
  expect((await c.usageReports.get()).next?.license).toEqual({ state: "none" });
});

test("a license's text is never in an error, nor written anywhere, whatever the answer", async () => {
  const text = "virtax-lic1_SECRET-TEXT-0123456789";
  const c = await serve();
  const written: string[] = [];
  const keep = (into: typeof process.stderr.write) => ((chunk: unknown, ...rest: unknown[]) => (written.push(String(chunk)), (into as (...args: unknown[]) => boolean)(chunk, ...rest))) as typeof process.stderr.write;
  const writes = [process.stdout.write, process.stderr.write] as const;
  const consoles = { log: console.log, error: console.error, warn: console.warn, info: console.info, debug: console.debug };
  process.stdout.write = keep(writes[0].bind(process.stdout));
  process.stderr.write = keep(writes[1].bind(process.stderr));
  for (const name of Object.keys(consoles) as (keyof typeof consoles)[]) console[name] = (...args: unknown[]) => written.push(args.map(String).join(" "));
  const errors: unknown[] = [];
  try {
    errors.push(await refusal(c.license.install({ text })));
    errors.push(await refusal(c.license.install({ text: `  ${text.replace("virtax-lic1_", "")}  ` })));
    const gone = cluster!.server.port;
    await cluster!.close();
    // The API gone: its node's own port, where nothing listens now, and not the default control port, where a node of
    // the machine the tests run on may answer.
    dialWith({ resolve: async () => ["127.0.0.1"], port: gone });
    waitForLeaderUpTo(300);
    errors.push(await refusal(c.license.install({ text })));
  } finally {
    process.stdout.write = writes[0];
    process.stderr.write = writes[1];
    Object.assign(console, consoles);
  }
  expect(errors.map((error) => (error as VirtaxError).failure.code)).toEqual(["rules-not-agreed", "not-taken", "api-unreachable"]);
  for (const error of errors) {
    const all = [String(error), (error as Error).stack ?? "", JSON.stringify(error), JSON.stringify((error as VirtaxError).failure), JSON.stringify(Object.entries(error as object))].join("\n");
    expect(all).not.toContain("SECRET-TEXT");
  }
  expect(written.join("\n")).not.toContain("SECRET-TEXT");
});
