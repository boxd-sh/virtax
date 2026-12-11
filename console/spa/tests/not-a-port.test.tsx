import { beforeAll, expect, spyOn, test } from "bun:test";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  api: typeof import("../src/console/console").api;
  Problem: typeof import("../src/ui/problem").Problem;
  PortPoint: typeof import("../src/console/ingress/port-point").PortPoint;
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { api } = await import("../src/console/console");
  const { Problem } = await import("../src/ui/problem");
  const { PortPoint } = await import("../src/console/ingress/port-point");
  kit = { React, act: React.act, createRoot, api, Problem, PortPoint };
});

async function shown(element: import("react").ReactElement): Promise<{ root: HTMLElement; done: () => Promise<void> }> {
  const root = document.createElement("div");
  document.body.appendChild(root);
  const rendered = kit.createRoot(root);
  await kit.act(async () => rendered.render(element));
  return {
    root,
    done: async () => {
      await kit.act(async () => rendered.unmount());
      root.remove();
    },
  };
}

test("a span in a failure reads from-to, as vx prints it, and a port as its number", async () => {
  const { React, Problem } = kit;
  const span = await shown(React.createElement(Problem, { of: { failure: "invalid", reason: "this is not a port, or not a span of ports", ports: { from: 100, to: 50 } } as never }));
  expect(span.root.querySelector("dl")?.textContent).toBe("ports100-50");
  await span.done();
  const one = await shown(React.createElement(Problem, { of: { failure: "invalid", reason: "this is not a port, or not a span of ports", port: 70000 } as never }));
  expect(one.root.querySelector("dl")?.textContent).toBe("port70000");
  await one.done();
});

test("the console's fake answers a port of nothing as not given and a number above 65535 or a backward span as not a port, before it looks anything up", async () => {
  const { api } = kit;
  const machine = "mch_none" as never;
  expect(await api.port.allocate({ range: "nowhere" as never, protocol: "tcp", port: 0 as never })).toMatchObject({ failure: "invalid", field: "port.port" });
  expect(await api.port.allocate({ range: "nowhere" as never, protocol: "tcp", port: 70000 as never })).toMatchObject({ failure: "invalid", reason: "this is not a port, or not a span of ports", port: 70000 });
  expect(await api.port.allocate({ range: "nowhere" as never, protocol: "tcp", port: { from: 100, to: 50 } as never })).toMatchObject({ ports: { from: 100, to: 50 } });
  expect(await api.port.allocate({ range: "nowhere" as never, protocol: "tcp", port: 70000 as never, to: { machine, net: "eth0" as never, port: 0 as never } })).toMatchObject({ field: "to.port" });
  expect(await api.port.point({ port: "prt_none" as never, to: { machine, net: "eth0" as never, port: 65536 as never } })).toMatchObject({ port: 65536 });
  expect(await api.gateway.create({ range: "nowhere" as never, port: { from: 65000, to: 65536 } as never })).toMatchObject({ ports: { from: 65000, to: 65536 } });
  expect(await api.host.create({ hostname: "a.example.com" as never, to: { machine, port: 70000 as never } } as never)).toMatchObject({ port: 70000 });
  expect(await api.host.point({ host: "hst_none" as never, to: { machine, port: 70000 as never } })).toMatchObject({ port: 70000 });
});

test("a not-a-port answer shows in the form through Problem", async () => {
  const { React, api, PortPoint } = kit;
  const { machines } = (await api.machine.list({})) as { machines: { id: string; shape: { kind: string; devices: { kind: string; name: string }[] } }[] };
  const oci = machines.find((one) => one.shape.kind === "oci")!;
  const net = oci.shape.devices.find((device) => device.kind === "net")!.name;
  const answer = spyOn(api.port, "point").mockResolvedValue({ failure: "invalid", reason: "this is not a port, or not a span of ports", port: 70000 } as never);
  const form = await shown(React.createElement(PortPoint, { port: { id: "prt_1", to: { machine: oci.id, net, port: 80 } } as never, done: () => {} }));
  for (let tries = 0; tries < 100 && ![...document.querySelectorAll("button")].some((one) => one.textContent?.trim() === "Point here" && !one.disabled); tries++) await kit.act(async () => new Promise((later) => setTimeout(later, 30)));
  const submit = [...document.querySelectorAll("button")].find((one) => one.textContent?.trim() === "Point here")!;
  await kit.act(async () => submit.click());
  await kit.act(async () => new Promise((later) => setTimeout(later, 50)));
  expect(answer).toHaveBeenCalled();
  expect(document.body.textContent).toContain("this is not a port, or not a span of ports");
  expect([...document.querySelectorAll("dl")].map((list) => list.textContent)).toContain("port70000");
  answer.mockRestore();
  await form.done();
}, 30_000);
