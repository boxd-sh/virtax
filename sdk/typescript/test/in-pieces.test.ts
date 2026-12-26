import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

// Bytes a caller gives to be sent, as a file's contents or a command's input, arrive whole and in order however the
// caller cut them: the SDK sends them in pieces no larger than one message may be, cutting a larger piece itself.

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  cluster = undefined;
  client = undefined;
});

const MiB = 1 << 20;
const whole = Buffer.concat([Buffer.alloc(MiB, "a"), Buffer.alloc(5 * MiB, "b"), Buffer.alloc(MiB, "c")]);

function sentWhole(pieces: Uint8Array[]): Buffer {
  expect(pieces.length).toBeGreaterThan(0);
  for (const piece of pieces) expect(piece.byteLength > 0 && piece.byteLength <= MiB).toBe(true);
  return Buffer.concat(pieces);
}

async function serving(handlers: Record<string, (call: any) => unknown>): Promise<Client> {
  cluster = await control({ handlers: handlers as never });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  return client;
}

/** A call that keeps the bytes of each message it is sent in FIELD, then says LAST once its caller ends its side. */
function keeping(pieces: Uint8Array[], field: "typed" | "chunk", last?: object) {
  return (call: grpc.ServerDuplexStream<any, any>) =>
    new Promise<void>((resolve) => {
      call.sendMetadata(new grpc.Metadata());
      call.on("data", (request: any) => {
        const bytes = field === "typed" ? request.typed?.bytes : request.chunk?.bytes;
        // A tunnel's last piece says that what it sends has ended, and carries no bytes.
        if (bytes && request.chunk?.ended !== true) pieces.push(new Uint8Array(bytes));
      });
      call.on("end", () => {
        if (last) call.write(last);
        call.end();
        resolve();
      });
    });
}

test("a command's input larger than a message arrives whole", async () => {
  const pieces: Uint8Array[] = [];
  const c = await serving({ "Inside.Exec": keeping(pieces, "typed", { exited: { code: 0 } }) });
  const ran = await c.machine.exec("mch_m1", ["wc", "-c"], { input: whole });
  expect(ran.code).toBe(0);
  expect(sentWhole(pieces).equals(whole)).toBe(true);
});

test("a write given a piece larger than a message arrives whole", async () => {
  const pieces: Uint8Array[] = [];
  const c = await serving({
    "Fs.Write": (call: any) =>
      new Promise((resolve) => {
        call.on("data", (request: any) => {
          if (request.chunk) pieces.push(new Uint8Array(request.chunk.bytes));
        });
        call.on("end", () => resolve({ path: Buffer.from("/data"), size: whole.length }));
      }),
  });
  await c.machine.fs.write("mch_m1", "/data", (async function* () {
    yield whole.subarray(0, MiB);
    yield whole.subarray(MiB, 6 * MiB);
    yield whole.subarray(6 * MiB);
  })());
  expect(sentWhole(pieces).equals(whole)).toBe(true);
});

test("a tunnel cuts what it is given, and a call sends its one message whole", async () => {
  const tunneled: Uint8Array[] = [];
  const called: Uint8Array[] = [];
  const c = await serving({ "Inside.Tunnel": keeping(tunneled, "chunk"), "Inside.Call": keeping(called, "chunk") });
  const tunnel = await c.machine.tunnel("mch_m1", 22);
  await tunnel.write(whole);
  await tunnel.end();
  for await (const _ of tunnel.output) void _;
  expect(sentWhole(tunneled).equals(whole)).toBe(true);
  await c.machine.service("mch_m1", "svc").unary("/a.B/C", new Uint8Array(2 * MiB));
  expect(called.map((piece) => piece.byteLength)).toEqual([2 * MiB]);
});

test("a write given an open file read 8 MiB at a time arrives whole", async () => {
  const { createReadStream, writeFileSync, mkdtempSync } = await import("node:fs");
  const { join } = await import("node:path");
  const { tmpdir } = await import("node:os");
  const path = join(mkdtempSync(join(tmpdir(), "in-pieces-")), "dump");
  writeFileSync(path, whole);
  const pieces: Uint8Array[] = [];
  const c = await serving({
    "Fs.Write": (call: any) =>
      new Promise((resolve) => {
        call.on("data", (request: any) => {
          if (request.chunk) pieces.push(new Uint8Array(request.chunk.bytes));
        });
        call.on("end", () => resolve({ path: Buffer.from("/data"), size: whole.length }));
      }),
  });
  await c.machine.fs.write("mch_m1", "/data", createReadStream(path, { highWaterMark: 8 * MiB }));
  expect(sentWhole(pieces).equals(whole)).toBe(true);
});

test("a write not awaited is all sent before what is said after it, and two such writes do not mix", async () => {
  let before = 0;
  let ended = false;
  const order: number[] = [];
  const c = await serving({
    "Inside.Exec": (call: grpc.ServerDuplexStream<any, any>) =>
      new Promise<void>((resolve) => {
        call.sendMetadata(new grpc.Metadata());
        call.on("data", (request: any) => {
          const bytes = request.typed?.bytes;
          if (bytes && !ended) {
            before += bytes.byteLength;
            order.push(bytes[0]);
          }
          if (request.typed?.end) {
            ended = true;
            call.write({ exited: { code: 0 } });
            call.end();
            resolve();
          }
        });
      }),
  });
  const process = await c.machine.spawn("mch_m1", ["wc", "-c"]);
  const first = new Uint8Array(3 * MiB + 10).fill(1);
  const second = new Uint8Array(2 * MiB).fill(2);
  void process.write(first);
  void process.write(second);
  await process.end();
  expect(await process.exit).toEqual({ code: 0 });
  expect(before).toBe(first.byteLength + second.byteLength);
  expect(order).toEqual([1, 1, 1, 1, 2, 2]);
});
