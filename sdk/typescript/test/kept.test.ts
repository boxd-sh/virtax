import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, VirtaxError, type Client, type Zone } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;
let zone: Zone;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
  zone = await client.zone.create({ domain: "apps.example.com" });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

test("a record set without a time to live reads back with 5 minutes, as vx zone set gives it", async () => {
  await client.zone.set(zone, { name: "www.apps.example.com", kind: "a", values: ["192.0.2.1"] });
  const asked = cluster.server.calls.find((call) => call.method === "Zone.Set")!.request as { ttl: unknown };
  expect(Number(asked.ttl)).toBe(300);
  expect((await client.zone.get(zone)).records).toEqual([{ name: "www.apps.example.com", kind: "a", values: ["192.0.2.1"], ttl: 300, by: "caller" }]);
});

test("a record set with a time to live keeps it", async () => {
  await client.zone.set(zone, { name: "www.apps.example.com", kind: "a", values: ["192.0.2.1"], ttl: 60 });
  expect((await client.zone.get(zone)).records[0]?.ttl).toBe(60);
});

test("a time to live of 0 given is still refused by control with its words", async () => {
  const refused = await client.zone.set(zone, { name: "www.apps.example.com", kind: "a", values: ["192.0.2.1"], ttl: 0 }).then(
    () => undefined,
    (caught: unknown) => caught,
  );
  expect(refused).toBeInstanceOf(VirtaxError);
  expect((refused as VirtaxError).failure).toMatchObject({ class: "invalid", code: "not-given", field: "ttl", message: "the request leaves out ttl" });
  expect((await client.zone.get(zone)).records).toEqual([]);
});

test("what Zone.Set leaves out is named in control's order: zone, name, values, then ttl", async () => {
  const named = async (record: Parameters<Client["zone"]["set"]>[1]) =>
    ((await client.zone.set(zone, record).then(
      () => undefined,
      (caught: unknown) => caught,
    )) as VirtaxError).failure;
  expect(await named({ name: "www.apps.example.com", kind: "a", values: [], ttl: 0 })).toMatchObject({ code: "not-given", field: "values", message: "the request leaves out values" });
  expect(await named({ name: "", kind: "a", values: [], ttl: 0 })).toMatchObject({ code: "not-given", field: "name" });
});
