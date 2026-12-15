import { afterEach, beforeEach, expect, test } from "bun:test";
import { connect, id, VirtaxError, type Client } from "virtax";
import { control, type Control } from "../src/testing/control.js";

let cluster: Control;
let client: Client;

beforeEach(async () => {
  cluster = await control();
  client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });
});

afterEach(async () => {
  await client.close();
  await cluster.close();
});

async function failure(promise: Promise<unknown>): Promise<VirtaxError["failure"]> {
  const error = await promise.then(
    () => undefined,
    (caught: unknown) => caught,
  );
  expect(error).toBeInstanceOf(VirtaxError);
  return (error as VirtaxError).failure;
}

test("registry credentials are made, read, listed, changed and removed, and never give a password back", async () => {
  const store = await client.secret.createStore({ secrets: { ghcr: "s3cret" } });
  const typed = await client.registryCredential.create({ registry: "GHCR.io", username: "robot", password: "hunter2", name: "builds" });
  expect(typed).toMatchObject({ registry: "ghcr.io", username: "robot", name: "builds" });
  expect(typed.id.startsWith("rgc_")).toBe(true);
  expect(typed.secret).toBeUndefined();
  expect(typed.made).toBeInstanceOf(Date);
  expect(JSON.stringify(typed)).not.toContain("hunter2");
  expect(id.kind(typed.id)).toBe("credential");

  const kept = await client.registryCredential.create({ registry: "index.docker.io", username: "me", password: client.secret.ref(store, "ghcr") });
  expect(kept).toMatchObject({ registry: "docker.io", secret: { store: store.id, name: "ghcr" } });
  expect(await client.registryCredential.get(kept.id)).toEqual(kept);
  expect((await client.registryCredential.list({ registry: "docker.io" })).map((one) => one.id)).toEqual([kept.id]);
  expect((await client.registryCredential.list({ name: "builds" })).map((one) => one.id)).toEqual([typed.id]);

  expect(await failure(client.secret.remove(client.secret.ref(store, "ghcr")))).toMatchObject({ class: "conflict", code: "secret-in-use" });
  const changed = await client.registryCredential.update(kept, { username: "robot-2", password: "plain", tags: ["ci"] });
  expect(changed).toMatchObject({ username: "robot-2", tags: ["ci"], registry: "docker.io" });
  expect(changed.secret).toBeUndefined();
  await client.secret.remove(client.secret.ref(store, "ghcr"));

  await client.registryCredential.remove(kept);
  expect(await failure(client.registryCredential.get(kept.id))).toEqual({
    class: "missing",
    code: "no-such-credential",
    credential: kept.id,
    message: "no such registry credential",
  });
});

test("an image is fetched with saved credentials of its own registry, or with a user and password", async () => {
  const ghcr = await client.registryCredential.create({ registry: "ghcr.io", username: "robot", password: "hunter2" });
  await client.image.oci("ghcr.io/team/app:1", { credentials: ghcr });
  await client.image.oci("ghcr.io/team/app:2", { credentials: ghcr.id });
  await client.image.oci("ghcr.io/team/app:3", { credentials: { username: "once", password: "pw" } });
  const sent = cluster.server.calls.filter((call) => call.method === "Disk.FromImage").map((call) => call.request as Record<string, unknown>);
  expect(sent.map((request) => request["credential"])).toEqual([ghcr.id, ghcr.id, undefined]);
  expect(sent[2]!["credentials"]).toMatchObject({ username: "once", text: "pw" });

  expect(await failure(client.image.oci("alpine:3", { credentials: ghcr }))).toEqual({
    class: "invalid",
    code: "other-registry",
    credential: ghcr.id,
    registry: "ghcr.io",
    image: "alpine:3",
    message: "the credential is for another registry than the image's",
  });
  expect((await failure(client.image.oci("ghcr.io/team/app:1", { credentials: id.credential("rgc_gone") }))).code).toBe("no-such-credential");
});
