import { expect, test } from "bun:test";
import { connect, VirtaxError } from "virtax";
import { createServer as httpServer } from "node:http";
import { createServer, type Socket } from "node:net";
import { dialWith, proxyFor, waitForLeaderUpTo } from "../src/internal/wire.js";
import { fake } from "../src/testing/fake.js";
// @ts-expect-error: a plain module of the tests, shared with node.mjs
import { afterClose, modes } from "./closed/closed.mjs";
// @ts-expect-error: a plain module of the tests, shared with node.mjs
import { asked } from "./closed/asked.mjs";

// A closed client holds nothing open: not a connection still being made to an address that never answers (dropped,
// not refused), whether the leader's own or the API's, nor a call under way. Each process ends within two seconds of
// its client's close, where it went on for over two minutes before.
test("a closed client holds nothing open, in bun, whatever it was still trying to reach", async () => {
  const got = (await afterClose(process.execPath)) as Record<string, { code: number; after: number; answered: boolean; proxied: number }>;
  for (const mode of modes) {
    expect(got[mode]?.code, mode).toBe(0);
    expect(got[mode]!.after, mode).toBeLessThan(2_000);
  }
  // Behind a proxy, the address is asked through it, as grpc reaches it: the call is answered there.
  for (const proxied of ["proxied", "proxied6"]) {
    expect(got[proxied], proxied).toMatchObject({ answered: true });
    expect(got[proxied]!.proxied, proxied).toBeGreaterThan(0);
  }
}, 120_000);

test("the proxy the probe takes is the one grpc-js takes, for every way of naming one or none", () => {
  const { mapProxyName } = require("@grpc/grpc-js/build/src/http_proxy");
  const grpcTakes = (host: string, environment: Record<string, string>) => {
    const before = { ...process.env };
    for (const name of ["grpc_proxy", "https_proxy", "http_proxy", "no_grpc_proxy", "no_proxy"]) delete process.env[name];
    Object.assign(process.env, environment);
    try {
      const mapped = mapProxyName({ scheme: "dns", path: `${host}:7400` }, {});
      return mapped.target.path === `${host}:7400` ? undefined : { at: mapped.target.path, creds: mapped.extraOptions["grpc.http_connect_creds"] };
    } finally {
      for (const name of ["grpc_proxy", "https_proxy", "http_proxy", "no_grpc_proxy", "no_proxy"]) delete process.env[name];
      Object.assign(process.env, before);
    }
  };
  const ways: Record<string, string>[] = [
    {},
    { http_proxy: "http://proxy.example:3128" },
    { https_proxy: "http://proxy.example" },
    { grpc_proxy: "http://g.example:1", https_proxy: "http://h.example:2", http_proxy: "http://p.example:3" },
    { https_proxy: "http://h.example:2", http_proxy: "http://p.example:3" },
    { http_proxy: "http://user:p%40ss@proxy.example:8080" },
    { http_proxy: "http://user@proxy.example:8080" },
    { http_proxy: "https://proxy.example:8443" },
    { http_proxy: "not a url" },
    { http_proxy: "http://proxy.example:3128", no_proxy: "10.0.0.0/8" },
    { http_proxy: "http://proxy.example:3128", no_proxy: "example.com,10.1.2.3" },
    { http_proxy: "http://proxy.example:3128", no_grpc_proxy: "api.example.com", no_proxy: "10.0.0.0/8" },
    { http_proxy: "http://proxy.example:3128", no_proxy: " 10.1.2.3" },
    { http_proxy: "http://[::1]:3128" },
    { http_proxy: "http://u:p@[2001:db8::7]" },
  ];
  for (const host of ["10.1.2.3", "10.9.9.9", "api.example.com", "other.example.org"]) {
    for (const environment of ways) {
      const probe = proxyFor(host, environment);
      // grpc-js keeps the address as the URL writes it, an IPv6 one in brackets; the probe connects to it without.
      const ours = probe === undefined ? undefined : { at: `${probe.host.includes(":") ? `[${probe.host}]` : probe.host}:${probe.port}`, creds: probe.creds };
      expect(ours, `${host} ${JSON.stringify(environment)}`).toEqual(grpcTakes(host, environment));
    }
  }
});

test("a proxy that will not reach the API is said, by where it is and what it answered, never with its credentials", async () => {
  let authorized: string | undefined;
  const proxy = httpServer();
  proxy.on("connect", (request, socket) => {
    authorized = request.headers["proxy-authorization"];
    socket.on("error", () => {});
    socket.end("HTTP/1.1 407 Proxy Authentication Required\r\n\r\n");
  });
  await new Promise<void>((resolve) => proxy.listen(0, "127.0.0.1", resolve));
  const at = (proxy.address() as { port: number }).port;
  const before = process.env["http_proxy"];
  process.env["http_proxy"] = `http://someone:s3cret@127.0.0.1:${at}`;
  waitForLeaderUpTo(1_500);
  dialWith({ resolve: async (name) => [name], port: 7400 });
  try {
    const client = await connect({ endpoint: "127.0.0.3", apiKey: "key-1" });
    const error = await client.network.list().catch((caught: unknown) => caught);
    await client.close();
    expect(error).toBeInstanceOf(VirtaxError);
    expect((error as VirtaxError).failure).toEqual({ class: "unavailable", code: "api-unreachable", message: `no control node of the API answers: the proxy at 127.0.0.1:${at} answered 407` });
    expect(String((error as VirtaxError).message)).not.toContain("s3cret");
    expect(authorized).toBe(`Basic ${Buffer.from("someone:s3cret").toString("base64")}`);
  } finally {
    if (before === undefined) delete process.env["http_proxy"];
    else process.env["http_proxy"] = before;
    waitForLeaderUpTo(undefined);
    dialWith(undefined);
    proxy.close();
  }
}, 30_000);

test("a call cut short by close is told the client is closed, not that the API did not answer", async () => {
  // A call under way, to a node that takes it and does not answer yet.
  const answering = await fake({ "Network.List": () => new Promise(() => {}) });
  const one = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  const listing = one.network.list().catch((error: unknown) => error);
  await new Promise((later) => setTimeout(later, 100));
  await one.close();
  await answering.close();
  // A call that looks for a node while the only one there takes connections and never speaks: no HTTP/2 settings,
  // no answer, so the call is still waiting for it when the close comes, whatever the timing.
  const held: Socket[] = [];
  const mute = createServer((socket) => {
    held.push(socket);
    socket.on("error", () => {});
  });
  await new Promise<void>((resolve) => mute.listen(0, "127.0.0.1", resolve));
  dialWith({ resolve: async () => ["127.0.0.1"], port: (mute.address() as { port: number }).port });
  // connect() looks for the leader too: a short wait for it there, and the call's own wait as it always is.
  waitForLeaderUpTo(200);
  let looking: unknown;
  try {
    const other = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
    waitForLeaderUpTo(undefined);
    const asked = other.network.list().catch((error: unknown) => error);
    await new Promise((later) => setTimeout(later, 300));
    await other.close();
    looking = await asked;
  } finally {
    waitForLeaderUpTo(undefined);
    dialWith(undefined);
    for (const socket of held) socket.destroy();
    mute.close();
  }
  for (const cut of [await listing, looking]) {
    expect(cut).toBeInstanceOf(VirtaxError);
    expect((cut as VirtaxError).failure).toEqual({ class: "unavailable", code: "closed", message: "the client is closed" });
  }
});

// An address that refuses at once (nothing listens there, or a proxy will not reach it) is asked at most once a slice
// of a second, as grpc's own wait for a connection asked it, never again at once: 3 s of connect() ask it at most 4
// times, and keep the processor busy for far less than that. (bun does not let node:net's connect be counted from
// outside, so for bun the direct case is told by the processor time alone.)
test("an address that refuses at once is asked at most once a slice, directly and through a proxy", async () => {
  const got = (await asked(process.execPath)) as { proxied: number; directBusy: number; proxiedBusy: number };
  expect(got.proxied).toBeGreaterThan(0);
  expect(got.proxied).toBeLessThanOrEqual(4);
  expect(got.directBusy).toBeLessThan(1_000);
  expect(got.proxiedBusy).toBeLessThan(1_000);
}, 60_000);
