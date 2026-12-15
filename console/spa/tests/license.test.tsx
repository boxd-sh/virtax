import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import type { Api } from "../src/api/api";
import type { LicenseSeen, Reporting } from "../src/api/types/license";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  License: typeof import("../src/console/cluster/license").License;
  Confirms: typeof import("../src/ui/confirm").Confirms;
  Notices: typeof import("../src/ui/notice").Notices;
  nag: typeof import("../src/console/cluster/license").nag;
  api: Api;
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { License, nag } = await import("../src/console/cluster/license");
  const { api } = await import("../src/console/console");
  const { Confirms } = await import("../src/ui/confirm");
  const { Notices } = await import("../src/ui/notice");
  kit = { React, act: React.act, createRoot, License, nag, api, Confirms, Notices };
});

const text = "virtax-lic1_c2VjcmV0LWxpY2Vuc2UtdGV4dA";

const today: { license: LicenseSeen; reporting: Reporting } = {
  license: { state: "none" },
  reporting: { sent: false, because: "no-cluster-id" },
};

const license = {
  id: "9b1e4c7a2f6d4e0b8c3a5f7e1d2b4c6a",
  licensee: "Acme GmbH",
  issued: "2026-12-01T00:00:00Z",
  expires: "2027-12-01T00:00:00Z",
  grace: 14,
  terms: "small-company" as const,
  cluster: "0f3c9a7e5b2d4c81a6e9f0b1c2d3e4f5",
  features: ["usage-reports-opt-out" as const],
};

const report = {
  format: 1,
  cluster: "0f3c9a7e5b2d4c81a6e9f0b1c2d3e4f5",
  release: "1.4.0",
  commit: "4c1f0e2a",
  sent: "2026-12-14T21:00:00Z",
  license: { state: "valid" as const, id: license.id, licensee: license.licensee, features: license.features },
  nodes: [{ kind: "control" as const }, { kind: "worker" as const, cpus: 32, memory: 128 * 2 ** 30 }],
  controls: 1,
  workers: 1,
  ingress: 0,
  workerCpus: 32,
  workerMemory: 128 * 2 ** 30,
  machines: 7,
  machineCpus: 12,
  machineMemory: 24 * 2 ** 30,
  disks: 9,
  networks: 2,
  points: 3,
};

type Faked = { license: LicenseSeen; reporting: Reporting; install?: Api["license"]["install"]; remove?: Api["license"]["remove"] };
const kept: { license?: Api["license"]; usageReports?: Api["usageReports"] } = {};

function answering(faked: Faked): { installed: string[]; removed: number } {
  const seen = { installed: [] as string[], removed: 0 };
  kept.license ??= { ...kit.api.license };
  kept.usageReports ??= { ...kit.api.usageReports };
  Object.assign(kit.api.license, {
    get: async () => faked.license,
    install: async (request: { text: string }) => {
      seen.installed.push(request.text);
      return faked.install ? faked.install(request) : faked.license;
    },
    remove: async () => {
      seen.removed++;
      return faked.remove ? faked.remove({}) : { state: "none" };
    },
  });
  Object.assign(kit.api.usageReports, { get: async () => faked.reporting });
  return seen;
}

afterEach(() => {
  if (kept.license) Object.assign(kit.api.license, kept.license);
  if (kept.usageReports) Object.assign(kit.api.usageReports, kept.usageReports);
  document.body.innerHTML = "";
});

async function shown(): Promise<{ page: HTMLElement; done: () => Promise<void> }> {
  const { React, act, createRoot, License, Confirms, Notices } = kit;
  const page = document.createElement("div");
  document.body.appendChild(page);
  const root = createRoot(page);
  await act(async () => root.render(React.createElement(React.Fragment, null, React.createElement(License), React.createElement(Confirms), React.createElement(Notices))));
  await act(async () => new Promise((later) => setTimeout(later, 20)));
  return { page, done: async () => act(async () => root.unmount()) };
}

function words(page: HTMLElement): string {
  return (page.textContent ?? "").replace(/\s+/g, " ");
}

function button(named: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll("button")].find((each) => each.textContent?.trim() === named);
}

async function type(into: HTMLInputElement | HTMLTextAreaElement, value: string): Promise<void> {
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(into), "value")!.set!;
  await kit.act(async () => {
    setter.call(into, value);
    into.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await kit.act(async () => {
    into.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
  });
}

describe("the banner", () => {
  test("says the spec's words for a cluster with no license, an expired one and one not accepted", () => {
    expect(kit.nag({ state: "none" })).toEqual({ tone: "ask", says: "This installation has no license key.", leads: "Get a free one." });
    expect(kit.nag({ state: "expired", license })).toEqual({ tone: "ask", says: "This installation's license has expired.", leads: "Get a new one." });
    expect(kit.nag({ state: "rejected", why: "unknown-key" })).toEqual({
      tone: "ask",
      says: "This installation's license is not accepted by this version of virtax.",
      leads: "See why.",
    });
  });

  test("is not there while a license stands", () => {
    for (const state of ["valid", "expiring-soon", "grace"] as const) expect(kit.nag({ state, license })).toBeUndefined();
  });
});

describe("the License screen", () => {
  test("reads well for a cluster as it answers today: no id, no license, no reports yet", async () => {
    answering(today);
    const { page, done } = await shown();
    const said = words(page);
    expect(said).toContain("A license is free and limits nothing.");
    expect(said).toContain("No license installed");
    expect(said).toContain("Everything works without one. Request a free license from boxd, then install it below.");
    expect(said).toContain("Reports are not sent yet. The cluster is given its id once all its nodes run a version that knows it.");
    expect(said).toContain("telemetry.boxd.sh");
    expect(said).not.toContain("Installed license");
    expect(said).not.toContain("The next report");
    expect(said).not.toContain("The report, if reports were on");
    expect(said).not.toContain("Turning reports off");
    expect(button("Install license")?.disabled).toBe(true);
    await done();
  });

  test("shows a license that stands with its terms, and the next report field for field", async () => {
    answering({ license: { cluster: license.cluster, state: "valid", license }, reporting: { sent: true, because: "not-turned-off", last: "2026-12-14T20:00:00Z", next: report } });
    const { page, done } = await shown();
    const said = words(page);
    expect(said).toContain("Acme GmbH");
    expect(said).toContain("Small Company Exception");
    expect(said).toContain("usage-reports-opt-out");
    expect(said).toContain("this cluster");
    expect(said).toContain("Turning reports off");
    expect(said).toContain("The next report");
    for (const field of ["Format", "Release", "Commit", "Control nodes", "Workers", "Ingress nodes", "Nodes", "Worker processors", "Worker memory", "Machines", "Machine processors", "Machine memory", "Disks", "Networks", "Points"]) {
      expect(said).toContain(field);
    }
    expect(said).toContain("32 processors");
    expect(said).toContain("processors not said");
    expect(button("Remove license")).toBeDefined();
    await done();
  });

  test("names the report it would send when reports are off", async () => {
    answering({ license: { state: "valid", license }, reporting: { sent: false, because: "turned-off", next: report } });
    const { page, done } = await shown();
    expect(words(page)).toContain("The report, if reports were on");
    expect(words(page)).toContain("Reports are not sent. The configuration turns them off, and the cluster's license allows it.");
    await done();
  });

  test("says why a license is not accepted and offers to remove it", async () => {
    const seen = answering({ license: { state: "rejected", why: "unknown-key" }, reporting: today.reporting });
    const { page, done } = await shown();
    expect(words(page)).toContain("The installed license is not accepted");
    expect(words(page)).toContain("The license is signed by a key this build of virtax does not know.");
    await kit.act(async () => button("Remove license")!.click());
    await kit.act(async () => new Promise((later) => setTimeout(later, 20)));
    expect(document.body.textContent).toContain("Remove this installation's license?");
    expect(seen.removed).toBe(0);
    await done();
  });

  test("an expired license is said, with what it named", async () => {
    answering({ license: { state: "expired", license }, reporting: today.reporting });
    const { page, done } = await shown();
    expect(words(page)).toContain("The license has expired");
    expect(words(page)).toContain("Acme GmbH");
    await done();
  });

  test("a text that is not taken shows the reason's words and never the text", async () => {
    const seen = answering({
      ...today,
      install: async () => ({ failure: "invalid", reason: "the text is not a license this cluster takes", why: "bad-signature" }),
    });
    const { page, done } = await shown();
    const field = page.querySelector("input, textarea") as HTMLInputElement;
    await type(field, `  ${text}  `);
    await kit.act(async () => button("Install license")!.click());
    await kit.act(async () => new Promise((later) => setTimeout(later, 20)));
    expect(seen.installed).toEqual([text]);
    expect(words(page)).toContain("The license's signature does not hold. The text may be cut short or changed.");
    expect(page.textContent).not.toContain(text);
    expect(field.value).toBe(`  ${text}  `);
    await type(field, `${text}x`);
    expect(words(page)).not.toContain("The license's signature does not hold.");
    await done();
  });

  test("an installed text empties the field", async () => {
    const seen = answering({ ...today, install: async () => ({ cluster: license.cluster, state: "valid", license }) });
    const { page, done } = await shown();
    const field = page.querySelector("input, textarea") as HTMLInputElement;
    await type(field, text);
    await kit.act(async () => button("Install license")!.click());
    await kit.act(async () => new Promise((later) => setTimeout(later, 20)));
    expect(seen.installed).toEqual([text]);
    expect(field.value).toBe("");
    const { told } = await import("../src/ui/notice");
    expect(told.map((notice) => notice.says)).toContain("Installed the license of Acme GmbH");
    await done();
  });

  test("Request a license opens the register page in a new tab", async () => {
    answering(today);
    const opened: unknown[][] = [];
    const before = window.open;
    window.open = ((...args: unknown[]) => {
      opened.push(args);
      return null;
    }) as typeof window.open;
    const { done } = await shown();
    await kit.act(async () => button("Request a license")!.click());
    window.open = before;
    expect(opened[0]?.[0]).toBe("https://virtax.dev/register");
    expect(opened[0]?.[1]).toBe("_blank");
    await done();
  });

  test("Request a license carries the cluster's id once the cluster has one", async () => {
    answering({ license: { cluster: license.cluster, state: "none" }, reporting: today.reporting });
    const opened: unknown[][] = [];
    const before = window.open;
    window.open = ((...args: unknown[]) => {
      opened.push(args);
      return null;
    }) as typeof window.open;
    const { done } = await shown();
    await kit.act(async () => button("Request a license")!.click());
    window.open = before;
    expect(opened[0]?.[0]).toBe("https://virtax.dev/register?cluster=0f3c9a7e5b2d4c81a6e9f0b1c2d3e4f5");
    expect(opened[0]?.[1]).toBe("_blank");
    await done();
  });

  test("an evaluation that names no cluster is said in the spec's words, refused or installed", async () => {
    const said = "An evaluation license names the cluster it is for, and this one names none.";
    answering({
      ...today,
      install: async () => ({ failure: "invalid", reason: "the text is not a license this cluster takes", why: "unbound-evaluation" }),
    });
    const refused = await shown();
    const field = refused.page.querySelector("input, textarea") as HTMLInputElement;
    await type(field, text);
    await kit.act(async () => button("Install license")!.click());
    await kit.act(async () => new Promise((later) => setTimeout(later, 20)));
    expect(words(refused.page)).toContain(said);
    await refused.done();
    document.body.innerHTML = "";
    answering({ license: { state: "rejected", why: "unbound-evaluation" }, reporting: today.reporting });
    const installed = await shown();
    expect(words(installed.page)).toContain("The installed license is not accepted");
    expect(words(installed.page)).toContain(said);
    await installed.done();
  });
});

describe("the fake cluster's report", () => {
  test("orders its nodes as the spec does: by kind, then processors, then memory", async () => {
    const { fakeApi } = await import("../src/api/fake");
    const answer = await fakeApi(() => "rows").usageReports.get({});
    if (!("next" in answer) || answer.next === undefined) throw new Error("the fake cluster has a next report");
    const kinds = ["control", "worker", "ingress"];
    const key = (node: { kind: string; cpus?: number; memory?: number }) => [kinds.indexOf(node.kind), node.cpus ?? -1, node.memory ?? -1];
    const keys = answer.next.nodes.map(key);
    expect(answer.next.nodes.length).toBeGreaterThan(2);
    for (let at = 1; at < keys.length; at++) {
      const [before, after] = [keys[at - 1]!, keys[at]!];
      const order = before[0]! - after[0]! || before[1]! - after[1]! || before[2]! - after[2]!;
      expect(order).toBeLessThanOrEqual(0);
    }
  });

  test("the screen shows the nodes in the order the report gives them", async () => {
    const { fakeApi } = await import("../src/api/fake");
    const reporting = await fakeApi(() => "rows").usageReports.get({});
    if (!("next" in reporting) || reporting.next === undefined) throw new Error("the fake cluster has a next report");
    answering({ license: { state: "none" }, reporting });
    const { page, done } = await shown();
    const row = [...page.querySelectorAll("div")].find((each) => each.firstElementChild?.textContent === "control" && each.parentElement?.children.length === reporting.next!.nodes.length);
    const shownKinds = [...(row?.parentElement?.children ?? [])].map((each) => each.firstElementChild?.textContent);
    expect(shownKinds).toEqual(reporting.next.nodes.map((node) => node.kind));
    await done();
  });
});
