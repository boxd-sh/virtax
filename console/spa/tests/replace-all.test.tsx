import { beforeAll, expect, test } from "bun:test";
import type { SecretStore } from "../src/api/types/model";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  ReplaceAll: typeof import("../src/console/secrets/replace-all").ReplaceAll;
  replaceReady: typeof import("../src/console/secrets/replace-all").replaceReady;
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { ReplaceAll, replaceReady } = await import("../src/console/secrets/replace-all");
  kit = { React, act: React.act, createRoot, ReplaceAll, replaceReady };
});

const store = { id: "sto_1", name: "app", secrets: ["token"], labels: {}, tags: [] } as unknown as SecretStore;

function buttons(named: string): HTMLButtonElement[] {
  return [...document.querySelectorAll("button")].filter((button) => button.textContent?.trim() === named);
}

test("with no pair left, the form is not ready and asks for at least one secret", () => {
  expect(kit.replaceReady([])).toBe("Add at least one secret");
  expect(kit.replaceReady([["token", ""]])).toBe("Give every secret a name and a value");
  expect(kit.replaceReady([["token", "x"]])).toBe(true);
});

test("removing the last pair of the form leaves Replace all secrets off", async () => {
  const { React, act, createRoot, ReplaceAll } = kit;
  const root = document.createElement("div");
  document.body.appendChild(root);
  const shown = createRoot(root);
  await act(async () => shown.render(React.createElement(ReplaceAll, { store, close: () => {} })));
  const [remove] = buttons("Remove");
  expect(remove).toBeDefined();
  await act(async () => remove!.click());
  expect(buttons("Remove")).toEqual([]);
  const [submit] = buttons("Replace all secrets");
  expect(submit?.disabled).toBe(true);
  const wrapper = submit!.parentElement!;
  await act(async () => wrapper.dispatchEvent(new FocusEvent("focusin", { bubbles: true })));
  await act(async () => wrapper.focus());
  await act(async () => new Promise((later) => setTimeout(later, 50)));
  expect(document.querySelector("[role=tooltip]")?.textContent).toBe("Add at least one secret");
  await act(async () => shown.unmount());
  root.remove();
});
