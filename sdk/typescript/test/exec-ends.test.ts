import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  cluster = undefined;
  client = undefined;
});

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** A control that says a command's last word and then holds its answers open for as long as the caller holds its side, as control 0.1.7 did. */
async function heldOpen(last: object): Promise<{ halfClosed: () => boolean }> {
  let ended = false;
  const answer = (call: grpc.ServerDuplexStream<unknown, unknown>) =>
    new Promise<void>((resolve) => {
      call.sendMetadata(new grpc.Metadata());
      call.once("data", () => {
        call.write({ output: encoder.encode("hi\n") });
        call.write({ errors: encoder.encode("err\n") });
        call.write(last);
      });
      call.on("end", () => {
        ended = true;
      });
      call.on("cancelled", () => resolve());
    });
  cluster = await control({ handlers: { "Inside.Exec": answer, "Inside.Join": answer } });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  return { halfClosed: () => ended };
}

function within<T>(promise: Promise<T>, ms: number): Promise<T> {
  return Promise.race([promise, new Promise<T>((_, reject) => setTimeout(() => reject(new Error(`no answer within ${ms} ms`)), ms))]);
}

test("exec answers once the command has exited, though control holds its answers open", async () => {
  await heldOpen({ exited: { code: 0 } });
  const ran = await within(client!.machine.exec("mch_m1", ["/bin/sh", "-c", "echo hi; echo err >&2"]), 3_000);
  expect({ code: ran.code, output: decoder.decode(ran.output), errors: decoder.decode(ran.errors) }).toEqual({ code: 0, output: "hi\n", errors: "err\n" });
});

test("a spawned process ends its output and its exit at exited, and ending its input half-closes the call", async () => {
  const seen = await heldOpen({ exited: { code: 3 } });
  const process = await client!.machine.spawn("mch_m1", ["cat"]);
  await process.end();
  expect(await within(process.exit, 3_000)).toEqual({ code: 3 });
  const output: string[] = [];
  for await (const chunk of process.output) output.push(decoder.decode(chunk));
  expect(output).toEqual(["hi\n"]);
  for (let tries = 0; tries < 50 && !seen.halfClosed(); tries += 1) await new Promise((resolve) => setTimeout(resolve, 20));
  expect(seen.halfClosed()).toBe(true);
});

test("a join ends at taken, though control holds its answers open", async () => {
  await heldOpen({ taken: {} });
  const process = await client!.machine.join("mch_m1", "shell");
  expect(await within(process.exit, 3_000)).toEqual({ taken: true });
  const errors: string[] = [];
  for await (const chunk of process.errors) errors.push(decoder.decode(chunk));
  expect(errors).toEqual(["err\n"]);
});
