import { beforeAll, expect, test } from "bun:test";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  api: typeof import("../src/console/console").api;
  forms: {
    NewPort: typeof import("../src/console/ingress/port-new").NewPort;
    NewGateway: typeof import("../src/console/ingress/gateway-new").NewGateway;
    NewHost: typeof import("../src/console/ingress/host-new").NewHost;
    HostPoint: typeof import("../src/console/ingress/host-point").HostPoint;
    PortPoint: typeof import("../src/console/ingress/port-point").PortPoint;
  };
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { api } = await import("../src/console/console");
  const { NewPort } = await import("../src/console/ingress/port-new");
  const { NewGateway } = await import("../src/console/ingress/gateway-new");
  const { NewHost } = await import("../src/console/ingress/host-new");
  const { HostPoint } = await import("../src/console/ingress/host-point");
  const { PortPoint } = await import("../src/console/ingress/port-point");
  kit = { React, act: React.act, createRoot, api, forms: { NewPort, NewGateway, NewHost, HostPoint, PortPoint } };
});

async function settle(ms = 30) {
  await kit.act(async () => new Promise((later) => setTimeout(later, ms)));
}

async function until<T>(find: () => T | undefined | null, what: string): Promise<T> {
  for (let tries = 0; tries < 100; tries++) {
    const found = find();
    if (found) return found;
    await settle();
  }
  throw new Error(`never shown: ${what}`);
}

function input(label: string): HTMLInputElement | undefined {
  const named = [...document.querySelectorAll("label")].find((one) => one.textContent?.trim() === label);
  const id = named?.getAttribute("for");
  return (id ? document.getElementById(id) : named?.parentElement?.querySelector("input")) as HTMLInputElement | undefined;
}

async function type(field: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  await kit.act(async () => {
    setter.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function press(field: HTMLInputElement, key: string) {
  await kit.act(async () => {
    field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
  });
}

function button(text: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll("button")].find((one) => one.textContent?.trim() === text);
}

async function click(element: HTMLElement) {
  await kit.act(async () => element.click());
}

type Form = { name: string; render: () => import("react").ReactElement; prepare: () => Promise<void>; field: string; submit: string };

async function forms(): Promise<Form[]> {
  const { React, api, forms } = kit;
  const { machines } = (await api.machine.list({})) as { machines: { id: string; shape: { kind: string; devices: { kind: string; name: string }[] } }[] };
  const oci = machines.find((one) => one.shape.kind === "oci")!;
  const net = oci.shape.devices.find((device) => device.kind === "net")!.name;
  const range = async () => {
    const trigger = await until(() => document.getElementById([...document.querySelectorAll("label")].find((label) => label.textContent?.trim() === "Range")?.getAttribute("for") ?? "") as HTMLButtonElement, "Range");
    await kit.act(async () => {
      trigger.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, pointerType: "mouse" }));
    });
    const option = await until(() => [...document.querySelectorAll("[role=option]")].find((one) => one.textContent?.includes("public")) as HTMLElement, "the range public");
    await kit.act(async () => {
      option.dispatchEvent(new PointerEvent("pointerup", { bubbles: true, button: 0, pointerType: "mouse" }));
      option.click();
    });
  };
  const one = async () => click(await until(() => [...document.querySelectorAll("button[role=radio]")].find((radio) => radio.parentElement?.textContent?.includes("This port")) as HTMLButtonElement, "This port"));
  const hostname = async () => type(await until(() => input("Name in DNS"), "Name in DNS"), "app.example.com");
  return [
    { name: "new port", render: () => React.createElement(forms.NewPort, {}), prepare: async () => { await range(); await one(); }, field: "Port", submit: "Get the port" },
    { name: "new gateway", render: () => React.createElement(forms.NewGateway, {}), prepare: async () => { await range(); await one(); }, field: "Port", submit: "Create gateway" },
    { name: "new host", render: () => React.createElement(forms.NewHost, { machine: oci.id as never }), prepare: hostname, field: "Port on the machine", submit: "Create host" },
    { name: "host point", render: () => React.createElement(forms.HostPoint, { host: { id: "hst_1", hostname: "a.example.com", to: { machine: oci.id, port: 80 } } as never, done: () => {} }), prepare: async () => {}, field: "Port on the machine", submit: "Point here" },
    { name: "port point", render: () => React.createElement(forms.PortPoint, { port: { id: "prt_1", to: { machine: oci.id, net, port: 80 } } as never, done: () => {} }), prepare: async () => {}, field: "Port on the machine", submit: "Point here" },
  ];
}

test("a port form is not ready with 70000 or 1.5 in its port field, keeps what was typed, and is ready again when the number fits", async () => {
  for (const form of await forms()) {
    const root = document.createElement("div");
    document.body.appendChild(root);
    const shown = kit.createRoot(root);
    await kit.act(async () => shown.render(form.render()));
    await form.prepare();
    const field = await until(() => input(form.field), `${form.name}: ${form.field}`);
    await until(() => button(form.submit), `${form.name}: ${form.submit}`);
    const off = () => button(form.submit)!.disabled;
    await type(field, "8080");
    expect([form.name, "8080", off()]).toEqual([form.name, "8080", false]);
    for (const wrong of ["70000", "1.5"]) {
      await type(field, wrong);
      expect([form.name, wrong, off(), field.value]).toEqual([form.name, wrong, true, wrong]);
    }
    await type(field, "65535");
    expect([form.name, "65535", off()]).toEqual([form.name, "65535", false]);
    await press(field, "ArrowUp");
    expect([form.name, "ArrowUp", field.value, off()]).toEqual([form.name, "ArrowUp", "65536", true]);
    await press(field, "ArrowDown");
    await press(field, "ArrowDown");
    expect([form.name, "ArrowDown", field.value, off()]).toEqual([form.name, "ArrowDown", "65534", false]);
    await kit.act(async () => shown.unmount());
    root.remove();
  }
}, 30_000);
