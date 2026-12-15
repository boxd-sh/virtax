import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, GiB, VirtaxError, type Client, type OciMachine } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;
let machine: OciMachine;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const network = await client.network.create({});
  machine = await client.machine.create({ cpus: 1, memory: GiB(1), from: await client.image.oci("docker.io/library/alpine:3"), devices: [client.machine.device.net({ network })] });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function failure(promise: Promise<unknown>): Promise<unknown> {
  const caught = await promise.then(
    () => undefined,
    (error: unknown) => error,
  );
  expect(caught).toBeInstanceOf(VirtaxError);
  return (caught as VirtaxError).failure;
}

test("a kept command is joined by its name, and the caller that had it is told it was taken", async () => {
  const first = await client.machine.spawn(machine, ["sh"], { as: "shell", keep: true, terminal: { columns: 80, rows: 24 } });
  const joined = await client.machine.join(machine, "shell");
  expect(await first.exit).toEqual({ taken: true });
  await joined.write("echo hi\n");
  await joined.write("exit\n");
  const output: string[] = [];
  for await (const chunk of joined.output) output.push(new TextDecoder().decode(chunk));
  expect(output.join("")).toBe("hi\n");
  expect(await joined.exit).toEqual({ code: 0 });
});

test("a name in use is refused, and a name not kept cannot be joined", async () => {
  await client.machine.spawn(machine, ["sh"], { as: "shell", keep: true, terminal: { columns: 80, rows: 24 } });
  const again = await client.machine.spawn(machine, ["sh"], { as: "shell", keep: true, terminal: { columns: 80, rows: 24 } });
  expect(await failure(again.exit)).toEqual({ class: "conflict", code: "exec-name-taken", exec: "shell", message: "a command of that name runs in the machine already" });
  const gone = await client.machine.join(machine, "gone");
  expect(await failure(gone.exit)).toEqual({ class: "missing", code: "no-such-exec", exec: "gone", message: "no command of that name is kept in the machine" });
});

test("as and keep go out only when given", async () => {
  const sent: Record<string, unknown>[] = [];
  await cluster.close();
  cluster = await control({
    handlers: {
      "Inside.Exec": (call) =>
        new Promise<void>((resolve) => {
          call.once("data", (request: Record<string, any>) => {
            sent.push(request["start"]["exec"]);
            call.write({ exited: { code: 0 } });
            call.end();
            resolve();
          });
        }),
    },
  });
  await client.close();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  await client.machine.exec("mch_any", ["true"]);
  await client.machine.exec("mch_any", ["true"], { as: "job", keep: true });
  expect(sent.map((exec) => [exec["as"] || null, exec["keep"] || null])).toEqual([
    [null, null],
    ["job", true],
  ]);
});
