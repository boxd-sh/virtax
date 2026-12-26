import { afterEach, beforeAll, describe, expect, test } from "bun:test";
import type { Failure } from "../src/kit/failure";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  SignIn: typeof import("../src/console/access/sign-in").SignIn;
  asked: typeof import("../src/console/console").asked;
  api: typeof import("../src/console/console").api;
};

let kit: Kit;
let keptSignIn: Kit["asked"]["signIn"];

beforeAll(async () => {
  const React = await import("react");
  const console = await import("../src/console/console");
  kit = {
    React,
    act: React.act,
    createRoot: (await import("react-dom/client")).createRoot,
    SignIn: (await import("../src/console/access/sign-in")).SignIn,
    asked: console.asked,
    api: console.api,
  };
  keptSignIn = kit.asked.signIn;
});

afterEach(() => {
  kit.asked.signIn = keptSignIn;
  document.body.innerHTML = "";
});

async function beginWith(refusal: Failure): Promise<{ words: string; done: () => Promise<void> }> {
  const { act, createRoot, React } = kit;
  kit.asked.signIn = async () => refusal;
  const page = document.createElement("div");
  document.body.appendChild(page);
  const root = createRoot(page);
  await act(async () => root.render(React.createElement(kit.SignIn)));
  const button = (): HTMLButtonElement => [...document.querySelectorAll("button")].find((each) => each.textContent?.trim() === "Sign in") as HTMLButtonElement;
  for (let tries = 0; tries < 100 && button().getAttribute("aria-busy"); tries++) await act(async () => new Promise((later) => setTimeout(later, 20)));
  await act(async () => button().click());
  await act(async () => new Promise((later) => setTimeout(later, 20)));
  return { words: (document.body.textContent ?? "").replace(/\s+/g, " "), done: async () => act(async () => root.unmount()) };
}

describe("a sign-in that cannot begin", () => {
  test("says no provider only when there is none", async () => {
    const { words, done } = await beginWith({ failure: "unavailable", reason: "the configuration names no provider to sign in with" });
    expect(words).toContain("Nobody can sign in yet");
    expect(words).toContain("No sign-in provider is configured");
    expect(words).not.toContain("Sign-in failed");
    await done();
  });

  for (const refusal of [
    { failure: "unavailable", reason: "the configured issuer is not reached over https: sign-in through it is refused", issuer: "http://id.example.com" },
    { failure: "unavailable", reason: "the provider cannot be reached", error: "connection refused" },
    { failure: "unavailable", reason: "the console cannot be reached", error: "TypeError: fetch failed" },
  ] as Failure[]) {
    test(`says why: ${refusal.reason}`, async () => {
      const { words, done } = await beginWith(refusal);
      expect(words).toContain("Sign-in failed");
      expect(words).toContain(refusal.reason);
      for (const [name, value] of Object.entries(refusal)) if (name !== "failure" && name !== "reason") expect(words).toContain(String(value));
      expect(words).not.toContain("Nobody can sign in yet");
      expect(words).toContain("Sign in again");
      await done();
    });
  }
});
