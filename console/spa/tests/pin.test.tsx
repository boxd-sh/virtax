import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import type { Api } from "../src/api/api";
import type { Disk, Point } from "../src/api/types/model";
import type { Action } from "../src/ui/action";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  DiskSheet: typeof import("../src/console/disks/sheet").DiskSheet;
  PointSheet: typeof import("../src/console/points/sheet").PointSheet;
  diskActions: typeof import("../src/console/disks/actions").diskActions;
  pointActions: typeof import("../src/console/points/actions").pointActions;
  pinnedOn: typeof import("../src/console/words").pinnedOn;
  PinToWorkers: typeof import("../src/console/pin").PinToWorkers;
  fakeApi: typeof import("../src/api/fake").fakeApi;
  api: Api;
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  kit = {
    React,
    act: React.act,
    createRoot: (await import("react-dom/client")).createRoot,
    DiskSheet: (await import("../src/console/disks/sheet")).DiskSheet,
    PointSheet: (await import("../src/console/points/sheet")).PointSheet,
    diskActions: (await import("../src/console/disks/actions")).diskActions,
    pointActions: (await import("../src/console/points/actions")).pointActions,
    pinnedOn: (await import("../src/console/words")).pinnedOn,
    PinToWorkers: (await import("../src/console/pin")).PinToWorkers,
    fakeApi: (await import("../src/api/fake")).fakeApi,
    api: (await import("../src/console/console")).api,
  };
});

const kept: Partial<Record<keyof Api, unknown>> = {};

function answering(area: keyof Api, calls: Record<string, (request: never) => Promise<unknown>>): void {
  kept[area] ??= { ...(kit.api[area] as object) };
  Object.assign(kit.api[area] as object, calls);
}

afterEach(() => {
  for (const [area, calls] of Object.entries(kept)) Object.assign(kit.api[area as keyof Api] as object, calls);
  document.body.innerHTML = "";
});

async function shown(element: import("react").ReactElement): Promise<{ done: () => Promise<void> }> {
  const { act, createRoot } = kit;
  const page = document.createElement("div");
  document.body.appendChild(page);
  const root = createRoot(page);
  await act(async () => root.render(element));
  await act(async () => new Promise((later) => setTimeout(later, 20)));
  return { done: async () => act(async () => root.unmount()) };
}

function field(name: string): string | undefined {
  const line = [...document.querySelectorAll("dt")].find((each) => each.textContent === name);
  return line?.nextElementSibling?.textContent ?? undefined;
}

function action(actions: (Action | "line")[], label: string): Action | undefined {
  return actions.find((each): each is Action => each !== "line" && each.label === label);
}

const GiB = 1024 ** 3;
const disk: Disk = { id: "dsk_a", name: "base", size: 10 * GiB, ready: true, frozen: false, made: "2026-12-19T09:00:00Z" };
const point: Point = { id: "pnt_a", name: "warm", of: "mch_a", shape: { cpus: 1, memory: GiB, kind: "oci", devices: [] }, disks: [], ready: true, made: "2026-12-19T09:00:00Z" };

describe("the words for a pin", () => {
  test("say no, every worker, or how many of how many and why one waits", () => {
    expect(kit.pinnedOn(undefined)).toBe("No");
    expect(kit.pinnedOn({ on: ["wrk-0", "wrk-1"], workers: 2 })).toBe("On every worker");
    expect(kit.pinnedOn({ on: ["wrk-0"], workers: 3, waiting: "it is being fetched" })).toBe("On 1 of 3 workers: it is being fetched");
    expect(kit.pinnedOn({ on: [], workers: 2 })).toBe("On 0 of 2 workers");
    expect(kit.pinnedOn({ on: [], workers: 0 })).toBe("No worker of its architecture yet");
    expect(kit.pinnedOn({ on: ["wrk-0", "wrk-1"], to: ["wrk-0", "wrk-1"], workers: 2 })).toBe("On 2 of 2 workers");
  });
});

describe("a disk's pin", () => {
  test("is offered as Pin to every worker, off while the disk is being made, and as Unpin once pinned", async () => {
    const asked: string[] = [];
    answering("disk", {
      pin: async (request: never) => (asked.push(`pin ${(request as { disk: string }).disk}`), disk),
      unpin: async (request: never) => (asked.push(`unpin ${(request as { disk: string }).disk}`), disk),
    });
    const pin = action(kit.diskActions(disk, () => {}), "Pin to every worker")!;
    expect(pin.off).toBeUndefined();
    expect(pin.done).toBe("Pinned base");
    expect(action(kit.diskActions(disk, () => {}), "Unpin")).toBeUndefined();
    await pin.does();
    expect(action(kit.diskActions({ ...disk, ready: false }, () => {}), "Pin to every worker")!.off).toBe("The disk is still being made");
    const unpin = action(kit.diskActions({ ...disk, pinned: { on: [], workers: 2 } }, () => {}), "Unpin")!;
    expect(unpin.done).toBe("Unpinned base");
    await unpin.does();
    expect(asked).toEqual(["pin dsk_a", "unpin dsk_a"]);
  });

  test("the sheet shows Pinned", async () => {
    answering("disk", { get: async () => ({ ...disk, pinned: { on: ["wrk-0"], workers: 2, waiting: "it is being fetched" } }) });
    answering("machine", { list: async () => ({ machines: [] }) });
    answering("point", { list: async () => ({ points: [] }) });
    let sheet = await shown(kit.React.createElement(kit.DiskSheet, { id: "dsk_a" }));
    expect(field("Pinned")).toBe("On 1 of 2 workers: it is being fetched");
    await sheet.done();
    answering("disk", { get: async () => disk });
    sheet = await shown(kit.React.createElement(kit.DiskSheet, { id: "dsk_a" }));
    expect(field("Pinned")).toBe("No");
    await sheet.done();
  });
});

describe("a point's pin", () => {
  test("is offered as Pin to every worker, off for a point that failed or is still kept, and as Unpin once pinned", async () => {
    const asked: string[] = [];
    answering("point", {
      pin: async (request: never) => (asked.push(`pin ${(request as { point: string }).point}`), point),
      unpin: async (request: never) => (asked.push(`unpin ${(request as { point: string }).point}`), point),
    });
    const pin = action(kit.pointActions(point, () => {}), "Pin to every worker")!;
    expect(pin.off).toBeUndefined();
    expect(pin.done).toBe("Pinned warm");
    await pin.does();
    expect(action(kit.pointActions({ ...point, failed: "lost" }, () => {}), "Pin to every worker")!.off).toBe("The point can never be used");
    expect(action(kit.pointActions({ ...point, ready: false }, () => {}), "Pin to every worker")!.off).toBe("The point is still being kept");
    const unpin = action(kit.pointActions({ ...point, pinned: { on: ["wrk-0"], workers: 1 } }, () => {}), "Unpin")!;
    expect(unpin.done).toBe("Unpinned warm");
    await unpin.does();
    expect(asked).toEqual(["pin pnt_a", "unpin pnt_a"]);
  });

  test("the sheet shows Pinned", async () => {
    answering("machine", { list: async () => ({ machines: [] }), get: async () => ({ failure: "missing", reason: "no such machine", machine: "mch_a" }) });
    answering("point", { get: async () => ({ ...point, pinned: { on: ["wrk-0", "wrk-1"], workers: 2 } }) });
    const sheet = await shown(kit.React.createElement(kit.PointSheet, { id: "pnt_a" }));
    expect(field("Pinned")).toBe("On every worker");
    await sheet.done();
  });
});

describe("the fake control plane", () => {
  test("answers a pin at once, then has a disk that says no architecture on every worker; unpin takes it off", async () => {
    const fake = kit.fakeApi(() => "rows");
    const made = (await fake.disk.create({ size: GiB })) as Disk;
    expect(await fake.disk.pin({ disk: made.id })).toMatchObject({ failure: "conflict", disk: made.id });
    await fake.disk.ready({ disk: made.id });
    const pinned = (await fake.disk.pin({ disk: made.id })) as Disk;
    const workers = pinned.pinned!.workers;
    expect(workers).toBeGreaterThan(1);
    expect(pinned.pinned).toEqual({ on: [], workers, waiting: "it is being fetched" });
    for (let tries = 0; tries < 80 && ((await fake.disk.get({ disk: made.id })) as Disk).pinned?.on.length !== workers; tries++) await new Promise((later) => setTimeout(later, 100));
    const whole = ((await fake.disk.get({ disk: made.id })) as Disk).pinned!;
    expect(whole.on).toHaveLength(workers);
    expect(whole.on).toContain("wrk-4");
    expect(whole.waiting).toBeUndefined();
    expect(((await fake.disk.unpin({ disk: made.id })) as Disk).pinned).toBeUndefined();
  }, 30000);

  test("keeps a disk of an architecture on its workers alone", async () => {
    const fake = kit.fakeApi(() => "rows");
    const arm = (await fake.disk.fromImage({ image: "docker.io/library/nginx:1.27", architecture: "arm64" })) as Disk;
    await fake.disk.ready({ disk: arm.id });
    expect(((await fake.disk.pin({ disk: arm.id })) as Disk).pinned).toEqual({ on: [], workers: 1, waiting: "it is being fetched" });
    for (let tries = 0; tries < 40 && ((await fake.disk.get({ disk: arm.id })) as Disk).pinned?.on.length !== 1; tries++) await new Promise((later) => setTimeout(later, 100));
    expect(((await fake.disk.get({ disk: arm.id })) as Disk).pinned).toEqual({ on: ["wrk-4"], workers: 1 });
  }, 30000);

  test("refuses a pin whole where a worker's own disk lacks the room", async () => {
    const fake = kit.fakeApi(() => "rows");
    const big = (await fake.disk.create({ size: 1500 * GiB })) as Disk;
    await fake.disk.ready({ disk: big.id });
    expect(await fake.disk.pin({ disk: big.id })).toMatchObject({ failure: "exhausted", reason: "a worker's own disk has no room to keep all of it" });
    expect(((await fake.disk.get({ disk: big.id })) as Disk).pinned).toBeUndefined();
  }, 30000);
});

describe("pinning to chosen workers", () => {
  const members = [
    { kind: "worker", name: "wrk-b", at: "10.0.1.11", membership: "serving", placement: "included", health: "alive", has: { architecture: "x86-64" } },
    { kind: "worker", name: "wrk-a", at: "10.0.1.10", membership: "serving", placement: "included", health: "alive", has: { architecture: "x86-64" } },
    { kind: "worker", name: "wrk-arm", at: "10.0.1.12", membership: "serving", placement: "included", health: "alive", has: { architecture: "arm64" } },
    { kind: "ingress", name: "ing-0", at: "10.0.2.10", membership: "serving", health: "alive", architecture: "x86-64" },
  ];

  function switches(): HTMLElement[] {
    return [...document.querySelectorAll("[role=switch]")] as HTMLElement[];
  }

  function labels(): string[] {
    return switches().map((each) => document.querySelector(`label[for="${each.id}"]`)?.textContent ?? "");
  }

  function pinButton(): HTMLButtonElement {
    return [...document.querySelectorAll("button")].find((each) => each.textContent?.trim() === "Pin to these workers") as HTMLButtonElement;
  }

  test("lists the workers of its architecture by name, those it is pinned to switched on, and pins to those switched on", async () => {
    answering("cluster", { nodes: async () => ({ controls: [], members, leader: "ctl-0" }) });
    const asked: string[][] = [];
    const { done } = await shown(
      kit.React.createElement(kit.PinToWorkers, { name: "base", pinned: { on: [], to: ["wrk-b"], workers: 1 }, architecture: "x86-64", pin: async (on: string[]) => (asked.push(on), disk) }),
    );
    expect(document.body.textContent).toContain("Pin to chosen workers");
    expect(document.body.textContent).toContain("A machine made from it goes on a worker that has it, when one can take the machine.");
    expect(labels()).toEqual(["wrk-a", "wrk-b"]);
    expect(switches().map((each) => each.getAttribute("aria-checked"))).toEqual(["false", "true"]);
    await kit.act(async () => switches()[0].click());
    await kit.act(async () => pinButton().click());
    expect(asked).toEqual([["wrk-b", "wrk-a"]]);
    const { told } = await import("../src/ui/notice");
    expect(told.map((one) => one.says)).toContain("Pinned base to 2 workers");
    await done();
  });

  test("lists every worker for what says no architecture, is off with none switched on, and shows a refusal", async () => {
    answering("cluster", { nodes: async () => ({ controls: [], members, leader: "ctl-0" }) });
    const { done } = await shown(
      kit.React.createElement(kit.PinToWorkers, {
        name: "base",
        pin: async () => ({ failure: "conflict", reason: "the worker is of another architecture than what is pinned", worker: "wrk-arm", architecture: "arm64", pinned: "x86-64" }),
      }),
    );
    expect(labels()).toEqual(["wrk-a", "wrk-arm", "wrk-b"]);
    expect(pinButton().disabled).toBe(true);
    await kit.act(async () => switches()[1].click());
    expect(pinButton().disabled).toBe(false);
    await kit.act(async () => pinButton().click());
    expect(document.body.textContent).toContain("the worker is of another architecture than what is pinned");
    expect(field("worker")).toBe("wrk-arm");
    await done();
  });

  test("the fake pins to the workers named, refuses one that cannot have it, and a second pin changes where it is kept", async () => {
    const fake = kit.fakeApi(() => "rows");
    const made = (await fake.disk.fromImage({ image: "docker.io/library/nginx:1.27" })) as Disk;
    await fake.disk.ready({ disk: made.id });
    expect(await fake.disk.pin({ disk: made.id, on: ["wrk-9"] })).toMatchObject({ failure: "missing", node: "wrk-9" });
    expect(await fake.disk.pin({ disk: made.id, on: ["ing-0"] })).toMatchObject({ failure: "invalid", node: "ing-0" });
    expect(await fake.disk.pin({ disk: made.id, on: ["wrk-4"] })).toEqual({ failure: "conflict", reason: "the worker is of another architecture than what is pinned", worker: "wrk-4", architecture: "arm64", pinned: "x86-64" });
    expect(((await fake.disk.get({ disk: made.id })) as Disk).pinned).toBeUndefined();
    expect(((await fake.disk.pin({ disk: made.id, on: ["wrk-0", "wrk-1"] })) as Disk).pinned).toEqual({ on: [], to: ["wrk-0", "wrk-1"], workers: 2, waiting: "it is being fetched" });
    for (let tries = 0; tries < 40 && ((await fake.disk.get({ disk: made.id })) as Disk).pinned?.on.length !== 2; tries++) await new Promise((later) => setTimeout(later, 100));
    expect(((await fake.disk.get({ disk: made.id })) as Disk).pinned).toEqual({ on: ["wrk-0", "wrk-1"], to: ["wrk-0", "wrk-1"], workers: 2 });
    expect(((await fake.disk.pin({ disk: made.id, on: ["wrk-1"] })) as Disk).pinned).toEqual({ on: ["wrk-1"], to: ["wrk-1"], workers: 1 });
  }, 30000);
});

describe("what the read of the branch found", () => {
  const members = [
    { kind: "worker", name: "wrk-old", at: "10.0.1.20", membership: "serving", placement: "included", health: "alive" },
    { kind: "worker", name: "wrk-x", at: "10.0.1.21", membership: "serving", placement: "included", health: "alive", has: { architecture: "x86-64" } },
    { kind: "worker", name: "wrk-arm", at: "10.0.1.22", membership: "serving", placement: "included", health: "alive", has: { architecture: "arm64" } },
  ];

  function labels(): string[] {
    return [...document.querySelectorAll("[role=switch]")].map((each) => document.querySelector(`label[for="${each.id}"]`)?.textContent ?? "");
  }

  test("a worker that has said no has is an x86-64 worker to the picker", async () => {
    answering("cluster", { nodes: async () => ({ controls: [], members, leader: "ctl-0" }) });
    let picker = await shown(kit.React.createElement(kit.PinToWorkers, { name: "base", architecture: "x86-64", pin: async () => disk }));
    expect(labels()).toEqual(["wrk-old", "wrk-x"]);
    await picker.done();
    picker = await shown(kit.React.createElement(kit.PinToWorkers, { name: "base", architecture: "arm64", pin: async () => disk }));
    expect(labels()).toEqual(["wrk-arm"]);
    await picker.done();
  });

  test("a pin the cluster's rules do not take yet is told as other refusals are", async () => {
    const refused = { failure: "unavailable", reason: "the cluster's nodes do not all run a build that can do this yet", needs: 9, agreed: 8, waitsFor: ["wrk-old"] };
    answering("disk", { pin: async () => refused });
    const { act } = await import("../src/ui/action");
    const { told } = await import("../src/ui/notice");
    await act(action(kit.diskActions(disk, () => {}), "Pin to every worker")!);
    expect(told.at(-1)).toMatchObject({ tone: "failed", says: "Pin to every worker did not work", failures: [refused] });
  });
});
