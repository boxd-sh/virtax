import { afterEach, expect, test } from "bun:test";
import { connect, type Client } from "@virtax/sdk";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control | undefined;
let client: Client | undefined;

afterEach(async () => {
  await client?.close();
  await cluster?.close();
});

test("a time before 1970 goes out as whole seconds below it and nanoseconds within the second, and reads back the same", async () => {
  const sent: unknown[] = [];
  cluster = await control({
    handlers: {
      "Access.CreateKey": ({ request }) => {
        sent.push(request["expires"]);
        return { key: { id: "key_old", of: "person-1", made: request["expires"], expires: request["expires"], labels: {}, tags: [] }, secret: "vx_old" };
      },
    },
  });
  client = await connect({ endpoint: "api.virtax.example", session: "session-token" });
  const times = ["1969-12-31T23:59:59.999Z", "1969-12-31T23:59:59.000Z", "1900-01-01T00:00:00.001Z", "1970-01-01T00:00:00.000Z", "2026-12-11T12:00:00.250Z"];
  const read: string[] = [];
  for (const time of times) read.push((await client.access.createKey({ expires: new Date(time) })).key.expires!.toISOString());
  expect(sent.map((one) => ({ ...(one as object) }))).toEqual([
    { seconds: -1, nanos: 999_000_000 },
    { seconds: -1, nanos: 0 },
    { seconds: -2208988800, nanos: 1_000_000 },
    { seconds: 0, nanos: 0 },
    { seconds: 1796990400, nanos: 250_000_000 },
  ]);
  expect(read).toEqual(times);
});

test("a date that is no time is refused before anything is sent", async () => {
  let calls = 0;
  cluster = await control({ handlers: { "Access.CreateKey": () => ((calls += 1), {}) } });
  client = await connect({ endpoint: "api.virtax.example", session: "session-token" });
  const caught = await client.access.createKey({ expires: new Date(Number.NaN) }).catch((error: unknown) => error);
  expect(caught).toBeInstanceOf(RangeError);
  expect((caught as RangeError & { code: string }).code).toBe("ERR_OUT_OF_RANGE");
  expect((caught as Error).message).toBe('The value of "expires.seconds" is out of range. It must be an integer. Received NaN');
  expect(calls).toBe(0);
});
