import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

// What a program says to a command that is already over, more input, the end of its input, a signal or a resize, is
// let fall without a failure, at whatever moment: what the command wrote and how it ended are read whole afterwards.
// The control here ends the call as control does, the moment the command is over, whatever the caller still sends.

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  cluster = undefined;
  client = undefined;
});

const decoder = new TextDecoder();

async function over(output: Uint8Array, pieces = 1): Promise<void> {
  const answer = (call: grpc.ServerDuplexStream<unknown, unknown>) =>
    new Promise<void>((resolve) => {
      call.once("data", () => {
        const size = Math.max(1, Math.ceil(output.length / pieces));
        for (let at = 0; at < output.length; at += size) call.write({ output: output.subarray(at, at + size) });
        call.write({ exited: { code: 0 } });
        resolve();
      });
    });
  cluster = await control({ handlers: { "Inside.Exec": answer } });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
}

function within<T>(promise: Promise<T>, ms: number): Promise<T> {
  return Promise.race([promise, new Promise<T>((_, reject) => setTimeout(() => reject(new Error(`no answer within ${ms} ms`)), ms))]);
}

async function whole(output: AsyncIterable<Uint8Array>): Promise<Uint8Array> {
  const parts: Uint8Array[] = [];
  for await (const part of output) parts.push(part);
  return Buffer.concat(parts);
}

test("what is said to a command that is over is let fall, and what it wrote is read whole", async () => {
  await over(new TextEncoder().encode("over\n"));
  for (const said of ["write", "signal", "resize", "end"] as const) {
    const process = await client!.machine.spawn("mch_m1", ["uname"]);
    await new Promise((resolve) => setTimeout(resolve, 200));
    if (said === "write") await within(process.write("more"), 3_000);
    if (said === "signal") await within(process.signal("TERM"), 3_000);
    if (said === "resize") await within(process.resize({ columns: 80, rows: 24 }), 3_000);
    await within(process.end(), 3_000);
    await within(process.end(), 3_000);
    expect([said, await within(process.exit, 3_000)]).toEqual([said, { code: 0 }]);
    expect([said, decoder.decode(await within(whole(process.output), 3_000))]).toEqual([said, "over\n"]);
  }
});

test("a write racing the end never loses what came", async () => {
  const sent = new Uint8Array(1 << 20).map((_, at) => at % 251);
  await over(sent, 16);
  for (let tries = 0; tries < 20; tries += 1) {
    const process = await client!.machine.spawn("mch_m1", ["head", "-c", "1048576"]);
    const typing = (async () => {
      for (let one = 0; one < 200; one += 1) await process.write("y\n");
      await process.end();
    })();
    const got = await within(whole(process.output), 5_000);
    await within(typing, 5_000);
    expect(await within(process.exit, 3_000)).toEqual({ code: 0 });
    expect(got.length).toBe(sent.length);
    expect(Buffer.from(got).equals(Buffer.from(sent))).toBe(true);
  }
});

test("a file the API refuses while it is still being sent is refused in the API's words", async () => {
  const { fake, Failed } = await import("../src/testing/fake.js");
  const server = await fake({
    "Fs.Write": (call: any) =>
      new Promise((_, refuse) => {
        call.once("data", () => refuse(new Failed("missing", "no such machine mch_m9")));
      }),
  });
  const made = await connect({ endpoint: "api.virtax.example" });
  try {
    for (let tries = 0; tries < 10; tries += 1) {
      const writing = made.machine.fs.write("mch_m9", "/big", new Uint8Array(16 * 2 ** 20));
      const refused = await within(writing.then(() => undefined, (error: Error) => error), 5_000);
      expect(refused?.message).toBe("no such machine mch_m9");
    }
  } finally {
    await made.close();
    await server.close();
  }
});
