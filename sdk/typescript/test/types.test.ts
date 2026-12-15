import { expect, test } from "bun:test";
import type { Client, OciResume } from "virtax";

function made(client: Client, from: OciResume) {
  // @ts-expect-error a machine from a point takes no size
  void client.machine.create({ from, cpus: 2 });
  // @ts-expect-error a machine from a point takes no variables
  void client.machine.create({ from, env: { PASSWORD: "x" } });
  // @ts-expect-error a machine from a point takes no services
  void client.machine.create({ from, services: [{ service: "metrics" }] });
  return client.machine.create({ from, name: "branch" });
}

test("a machine from a point is refused a size, variables and services by the types", () => {
  expect(typeof made).toBe("function");
});
