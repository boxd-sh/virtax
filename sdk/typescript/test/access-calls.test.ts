import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, VirtaxError, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", session: "session-token" });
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

test("a sign-in at a browser begins, finishes once, and is refused for an answer that vouches for no one", async () => {
  expect(await client.access.provider()).toBe("https://accounts.virtax.example");
  const begun = await client.access.begin();
  expect(begun.at).toContain(begun.attempt);
  expect(await failure(client.access.finish(begun.attempt, "https://console.virtax.example/back"))).toMatchObject({ class: "invalid", code: "refused" });
  const again = await client.access.begin();
  const session = await client.access.finish(again.attempt, "https://console.virtax.example/back?code=c");
  expect(session.person.email).toBe("ada@example.com");
  expect(await failure(client.access.finish(again.attempt, "https://console.virtax.example/back?code=c"))).toMatchObject({ class: "missing", code: "no-such-attempt" });
  expect(await failure(client.access.finish("", "x"))).toMatchObject({ code: "not-given", field: "attempt" });
});

test("a pairing is read before it is approved, and one of the caller's keys is got by its id", async () => {
  const waiting = await client.access.pairing("ABCD-EFGH");
  expect(waiting.what).toBe("vx on build-7");
  expect(waiting.since).toBeInstanceOf(Date);
  expect(await failure(client.access.pairing("NOPE-NOPE"))).toMatchObject({ class: "missing", code: "no-such-pairing" });
  const { key } = await client.access.createKey({ name: "ci" });
  expect((await client.access.getKey(key)).name).toBe("ci");
  expect(await failure(client.access.getKey("key_none"))).toMatchObject({ class: "missing", code: "no-such-key", key: "key_none" });
});
