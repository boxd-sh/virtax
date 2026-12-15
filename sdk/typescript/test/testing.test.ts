import { afterEach, expect, test } from "bun:test";
import { connect, GiB, type Client, type OciMachine } from "virtax";
import { control, type Control } from "virtax/testing";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  client = undefined;
  cluster = undefined;
});

async function machineOn(c: Client): Promise<OciMachine> {
  const network = await c.network.create({ name: "n" });
  return c.machine.create({
    name: "db",
    cpus: 1,
    memory: GiB(1),
    from: await c.image.oci("docker.io/library/postgres:17"),
    devices: [c.machine.device.net({ network })],
  });
}

test("a test scripts what exec does inside a machine, and it shares the machine's files with fs", async () => {
  cluster = await control({
    exec: async (exec, files) => {
      if (exec.command[0] === "initdb") {
        files.set("/var/lib/postgresql/PG_VERSION", { type: "ENTRY_TYPE_FILE", bytes: new TextEncoder().encode("17\n"), mode: 0o600 });
        return { output: "initialized\n", code: 0 };
      }
      if (exec.command[0] === "cat") {
        const found = files.get(exec.command[1] ?? "");
        return found?.bytes ? { output: found.bytes } : { errors: "no such file\n", code: 1 };
      }
      return { errors: `${exec.command[0]}: not found (as ${exec.user ?? "root"}, ${new TextDecoder().decode(exec.input)})\n`, code: 127 };
    },
  });
  client = await connect({ endpoint: "api.virtax.example" });
  const machine = await machineOn(client);

  const init = await client.machine.exec(machine, ["initdb", "-D", "/var/lib/postgresql"]);
  expect([init.code, new TextDecoder().decode(init.output)]).toEqual([0, "initialized\n"]);
  expect(await client.machine.fs.readText(machine, "/var/lib/postgresql/PG_VERSION")).toBe("17\n");

  await client.machine.fs.write(machine, "/etc/motd", "hello\n");
  const read = await client.machine.exec(machine, ["cat", "/etc/motd"]);
  expect(new TextDecoder().decode(read.output)).toBe("hello\n");

  const missing = await client.machine.exec(machine, ["psql"], { user: "postgres", input: "select 1" });
  expect(missing.code).toBe(127);
  expect(new TextDecoder().decode(missing.errors)).toBe("psql: not found (as postgres, select 1)\n");
  expect(cluster.files(machine.id).has("/etc/motd")).toBe(true);
});

test("a test overrides any call of the fake control plane", async () => {
  cluster = await control({ handlers: { "Network.List": () => ({ networks: [{ id: "net_given", name: "given", labels: {}, tags: [] }] }) } });
  client = await connect({ endpoint: "api.virtax.example" });
  expect((await client.network.list()).map((network) => network.id)).toEqual(["net_given"]);
  expect((await client.network.create({ name: "still made" })).name).toBe("still made");
});

test("the fake answers an https:// endpoint too, so a test uses the endpoint a program is given", async () => {
  cluster = await control();
  client = await connect({ endpoint: "https://api.virtax.example", apiKey: "key-1" });
  expect((await client.network.create({ name: "over https" })).name).toBe("over https");
  expect(cluster.server.calls.map((call) => [call.method, call.authorization])).toEqual([["Network.Create", "Bearer key-1"]]);
});

test("a console asked of a machine that is gone is refused as missing, as control refuses it, and the fake goes on", async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const machine = await machineOn(client);
  await client.machine.stop(machine, { force: true });
  await client.machine.remove(machine);
  const refused = await (async () => {
    const serial = await client!.machine.console(machine);
    for await (const _ of serial.output) break;
  })().then(
    () => undefined,
    (error: unknown) => error,
  );
  expect(refused).toMatchObject({ failure: { class: "missing", code: "no-such-machine", machine: machine.id } });
  expect(await client.machine.list()).toEqual([]);
});
