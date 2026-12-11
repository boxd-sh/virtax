import { beforeAll, expect, spyOn, test } from "bun:test";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  api: typeof import("../src/console/console").api;
  Resize: typeof import("../src/console/machines/resize").Resize;
  Stop: typeof import("../src/console/machines/stop").Stop;
  NewMachine: typeof import("../src/console/machines/new").NewMachine;
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { api } = await import("../src/console/console");
  const { Resize } = await import("../src/console/machines/resize");
  const { Stop } = await import("../src/console/machines/stop");
  const { NewMachine } = await import("../src/console/machines/new");
  kit = { React, act: React.act, createRoot, api, Resize, Stop, NewMachine };
});

const settle = (ms = 30) => kit.act(async () => new Promise((later) => setTimeout(later, ms)));

async function until<T>(find: () => T | undefined | null, what: string): Promise<T> {
  for (let tries = 0; tries < 100; tries++) {
    const found = find();
    if (found) return found;
    await settle();
  }
  throw new Error(`never shown: ${what}`);
}

function input(label: string): HTMLInputElement | undefined {
  const named = [...document.querySelectorAll("label")].find((one) => one.textContent?.trim().replace(/ \(optional\)$/, "") === label);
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

function button(text: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll("button")].find((one) => one.textContent?.trim() === text);
}

/** The words the button shows while it cannot be pressed: its hint, opened as a person's focus opens it. */
async function words(text: string): Promise<string | undefined> {
  const wrapper = button(text)!.parentElement!;
  await kit.act(async () => wrapper.dispatchEvent(new FocusEvent("focusin", { bubbles: true })));
  await kit.act(async () => wrapper.focus());
  await settle(50);
  const said = document.querySelector("[role=tooltip]")?.textContent ?? undefined;
  await kit.act(async () => wrapper.dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
  await kit.act(async () => wrapper.blur());
  await settle(30);
  return said;
}

async function enter(field: HTMLInputElement) {
  await kit.act(async () => {
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
  await settle();
}

async function shown(element: import("react").ReactElement): Promise<() => Promise<void>> {
  const root = document.createElement("div");
  document.body.appendChild(root);
  const rendered = kit.createRoot(root);
  await kit.act(async () => rendered.render(element));
  return async () => {
    await kit.act(async () => rendered.unmount());
    root.remove();
  };
}

async function aMachine() {
  const { machines } = (await kit.api.machine.list({})) as { machines: { shape: { kind: string; most?: { cpus: number } } }[] };
  return machines.find((one) => one.shape.kind === "oci" && one.shape.most?.cpus === 4)! as never;
}

test("Resize with 5 processors where the machine can grow to 4, or with 0, is never sent: the button says why, and Enter does nothing", async () => {
  const resize = spyOn(kit.api.machine, "resize");
  const done = await shown(kit.React.createElement(kit.Resize, { machine: await aMachine(), back: () => {} }));
  const processors = await until(() => input("Processors"), "Processors");
  for (const [typed, says] of [
    ["5", "Processors: At most 4"],
    ["0", "Processors: At least 1"],
  ] as const) {
    await type(processors, typed);
    expect([typed, button("Resize machine")!.disabled, await words("Resize machine")]).toEqual([typed, true, says]);
    await enter(processors);
    expect([typed, resize.mock.calls.length]).toEqual([typed, 0]);
  }
  await type(processors, "3");
  expect(button("Resize machine")!.disabled).toBe(false);
  resize.mockRestore();
  await done();
}, 30_000);

test("Stop with -5 seconds to shut down is never sent", async () => {
  const stop = spyOn(kit.api.machine, "stop");
  const done = await shown(kit.React.createElement(kit.Stop, { machine: await aMachine(), back: () => {} }));
  const grace = await until(() => input("Time to shut down"), "Time to shut down");
  await type(grace, "-5");
  expect([button("Stop machine")!.disabled, await words("Stop machine")]).toEqual([true, "Time to shut down: At least 0"]);
  await enter(grace);
  await kit.act(async () => button("Stop machine")!.click());
  await settle();
  expect(stop.mock.calls.length).toBe(0);
  stop.mockRestore();
  await done();
}, 30_000);

test("a new machine that can grow to 0 processors, or whose memory is no number, is never sent, and the first wrong field from the top is named", async () => {
  const create = spyOn(kit.api.machine, "create");
  const done = await shown(kit.React.createElement(kit.NewMachine, {}));
  const fold = await until(() => [...document.querySelectorAll("button[aria-expanded]")].find((one) => one.textContent?.startsWith("Advanced")) as HTMLButtonElement | undefined, "Advanced");
  await kit.act(async () => fold.click());
  const grow = await until(() => input("Can grow to"), "Can grow to");
  const memory = await until(() => input("And to"), "And to");
  await type(memory, "lots");
  expect([button("Create machine")!.disabled, await words("Create machine")]).toEqual([true, "And to: A number"]);
  await type(grow, "0");
  expect(await words("Create machine")).toBe("Can grow to: At least 1");
  await enter(memory);
  expect(create.mock.calls.length).toBe(0);
  create.mockRestore();
  await done();
}, 30_000);
