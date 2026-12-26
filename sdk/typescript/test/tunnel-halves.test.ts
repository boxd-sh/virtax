import { afterEach, expect, test } from "bun:test";
import * as grpc from "@grpc/grpc-js";
import { connect, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

// A tunnel's directions end by themselves: the machine's end that has said all it has to say still gets what is
// written after, and the caller's end of what it writes is said to it.

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
  cluster = undefined;
  client = undefined;
});

test("a tunnel's output ends where the machine's end ends, and what is written after still reaches it", async () => {
  const heard: string[] = [];
  let starts: any[] = [];
  let ended: () => void = () => {};
  const callerEnded = new Promise<void>((resolve) => (ended = resolve));
  cluster = await control({
    handlers: {
      "Inside.Tunnel": (call: grpc.ServerDuplexStream<any, any>) =>
        new Promise<void>((resolve) => {
          call.sendMetadata(new grpc.Metadata());
          call.on("data", (request: any) => {
            if (request.start) {
              starts.push(request.start);
              call.write({ bytes: Buffer.from("hi") });
              call.write({ ended: true });
            } else if (request.chunk?.ended === true) {
              ended();
              call.end();
              resolve();
            } else if (request.chunk) heard.push(Buffer.from(request.chunk.bytes).toString());
          });
        }),
    } as never,
  });
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const tunnel = await client.machine.tunnel("mch_m1", 9000);
  const came: string[] = [];
  for await (const piece of tunnel.output) came.push(Buffer.from(piece).toString());
  expect(came).toEqual(["hi"]);
  expect(starts[0].halves).toBe(true);
  await tunnel.write("the rest");
  await tunnel.end();
  await callerEnded;
  expect(heard).toEqual(["the rest"]);
});
