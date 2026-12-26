import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

// A tunnel says halves: each direction ends by itself, as on a TCP connection, so what is written after the
// machine's end ended its own still reaches it.

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  cluster = undefined;
  client = undefined;
});

const MiB = 1 << 20;

async function serving(handlers: Record<string, (call: any) => unknown>): Promise<Client> {
  cluster = await control({ handlers: handlers as never });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  return client;
}

async function all(output: AsyncIterable<Uint8Array>): Promise<string> {
  const pieces: Uint8Array[] = [];
  for await (const piece of output) pieces.push(piece);
  return Buffer.concat(pieces).toString();
}

test("a tunnel sends on after the machine's end ended its own, and says its own end", async () => {
  let halves: unknown;
  let heard = 0;
  let told: () => void = () => {};
  const ended = new Promise<void>((resolve) => {
    told = resolve;
  });
  const c = await serving({
    "Inside.Tunnel": (call: grpc.ServerDuplexStream<any, any>) =>
      new Promise<void>((resolve) => {
        call.sendMetadata(new grpc.Metadata());
        call.on("data", (request: any) => {
          if (request.start) {
            halves = request.start.halves;
            call.write({ bytes: Buffer.from("hi") });
            call.write({ ended: true });
            return;
          }
          heard += request.chunk?.bytes?.length ?? 0;
          if (request.chunk?.ended) {
            told();
            call.end();
            resolve();
          }
        });
      }),
  });
  const tunnel = await c.machine.tunnel("mch_m1", 9000);
  expect(await all(tunnel.output)).toBe("hi");
  await tunnel.write(new Uint8Array(MiB).fill(7));
  await tunnel.end();
  await ended;
  expect(halves).toBe(true);
  expect(heard).toBe(MiB);
});

test("a tunnel through a control of a build before halves ends with its call, as before", async () => {
  const c = await serving({
    "Inside.Tunnel": (call: grpc.ServerDuplexStream<any, any>) =>
      new Promise<void>((resolve) => {
        call.sendMetadata(new grpc.Metadata());
        call.once("data", () => {
          call.write({ bytes: Buffer.from("hi") });
          call.end();
          resolve();
        });
      }),
  });
  const tunnel = await c.machine.tunnel("mch_m1", 9001);
  expect(await all(tunnel.output)).toBe("hi");
  await tunnel.write("after the end");
  await tunnel.end();
});
