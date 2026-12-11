import { afterEach, expect, test } from "bun:test";
import { connect, VirtaxError, type Client } from "@virtax/sdk";
import { dialWith, waitForLeaderUpTo } from "../src/internal/wire.js";
import { fake, Failed, type Fake } from "../src/testing/fake.js";

const open: Fake[] = [];
const clients: Client[] = [];

afterEach(async () => {
  waitForLeaderUpTo(undefined);
  dialWith(undefined);
  for (const client of clients.splice(0)) await client.close();
  for (const server of open.splice(0)) await server.close();
});

async function failure(call: Promise<unknown>): Promise<VirtaxError["failure"]> {
  const error = await call.then(
    () => undefined,
    (caught: unknown) => caught,
  );
  expect(error).toBeInstanceOf(VirtaxError);
  return (error as VirtaxError).failure;
}

test("a call that cannot be sent is api-unreachable, with what happened as its message", async () => {
  waitForLeaderUpTo(300);
  dialWith({ resolve: async () => ["127.0.0.1"], port: 1 });
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  expect(await failure(client.network.list())).toEqual({ class: "unavailable", code: "api-unreachable", message: "no control node of the API answers" });
});

test("a call whose connection breaks before the answer is connection-lost", async () => {
  let server: Fake | undefined;
  server = await fake({
    "Network.List": () => {
      setTimeout(() => server?.close(), 50);
      return new Promise(() => {});
    },
  });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  const lost = await failure(client.network.list());
  expect(lost.class).toBe("unavailable");
  expect(lost.code).toBe("connection-lost");
  expect(lost.message).toBe("the connection to a control node broke before it answered");
});

test("a call whose outcome is unknown says so and is not made again", async () => {
  const server = await fake({
    "Network.Create": () => {
      throw new Failed("unavailable", "the proposal may or may not have been made", {}, "virtax.cluster.OutcomeUnknown");
    },
  });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  expect(await failure(client.network.create({ name: "maybe" }))).toEqual({
    class: "unavailable",
    code: "outcome-unknown",
    message: "the proposal may or may not have been made",
  });
  expect(server.calls.filter((call) => call.method === "Network.Create")).toHaveLength(1);
});

test("an operation the control node does not do yet says so in words", async () => {
  const server = await fake({
    "Cluster.Pool": () => {
      throw Object.assign(new Error("Not yet implemented"), { code: 12, details: "Not yet implemented" });
    },
  });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  expect(await failure(client.cluster.pool())).toEqual({ class: "unavailable", code: "not-in-api", proposed: true, message: "the API does not do this yet" });
});

test("a key that is not one and rules the cluster has not agreed to are typed failures with exactly their fields", async () => {
  const server = await fake({
    "Gateway.Authorize": () => {
      throw new Failed("invalid", "this is not a public key in OpenSSH's form", {}, "virtax.cluster.NotAKey");
    },
    "Host.Create": () => {
      throw new Failed("unavailable", "the cluster's nodes do not all run a build that can do this yet", { needs: 2, agreed: 1, waits_for: ["worker-1"] }, "virtax.control.machine.RulesNotAgreed");
    },
  });
  open.push(server);
  const client = await connect({ endpoint: "api.virtax.example" });
  clients.push(client);
  expect(await failure(client.gateway.authorize("gtw_1", "not a key"))).toEqual({ class: "invalid", code: "not-a-key", message: "this is not a public key in OpenSSH's form" });
  expect(await failure(client.host.create({ hostname: "a.example.com" }))).toEqual({
    class: "unavailable",
    code: "rules-not-agreed",
    needs: 2,
    agreed: 1,
    waitsFor: ["worker-1"],
    message: "the cluster's nodes do not all run a build that can do this yet",
  });
});
