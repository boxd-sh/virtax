import { beforeAll, describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { colour } from "../src/ui/tokens";

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  Banner: typeof import("../src/ui/banner").Banner;
};

let kit: Kit;

beforeAll(async () => {
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { Banner } = await import("../src/ui/banner");
  kit = { React, act: React.act, createRoot, Banner };
});

async function band(tone: "note" | "warning" | "ask"): Promise<{ button: HTMLButtonElement; leads: HTMLElement; done: () => Promise<void> }> {
  const { React, act, createRoot, Banner } = kit;
  const root = document.createElement("div");
  document.body.appendChild(root);
  const shown = createRoot(root);
  await act(async () => shown.render(React.createElement(Banner, { tone, says: "This installation has no license key.", leads: "Get a free one.", go: () => {} })));
  const button = root.querySelector("button")!;
  const leads = button.lastElementChild as HTMLElement;
  return {
    button,
    leads,
    done: async () => {
      await act(async () => shown.unmount());
      root.remove();
    },
  };
}

function classes(element: Element): string[] {
  return element.className.split(/\s+/);
}

describe("the banner", () => {
  test("is a row high, its words large and medium, for every tone", async () => {
    for (const tone of ["note", "warning", "ask"] as const) {
      const { button, leads, done } = await band(tone);
      expect(classes(button)).toContain("min-h-row");
      expect(classes(button)).toContain("text-large");
      expect(classes(button)).toContain("font-medium");
      expect(classes(leads)).toContain("font-strong");
      await done();
    }
  });

  test("asks in a full orange, its words on it, the way on always underlined", async () => {
    const { button, leads, done } = await band("ask");
    expect(classes(button)).toContain("bg-attention");
    expect(classes(button)).toContain("text-on-attention");
    expect(classes(leads)).toContain("underline");
    expect(classes(leads)).toContain("text-on-attention");
    expect(classes(leads)).not.toContain("group-hover:underline");
    await done();
  });

  test("a note and a warning underline the way on only under the pointer", async () => {
    for (const [tone, band_, words] of [
      ["note", "bg-accent-soft", "text-accent"],
      ["warning", "bg-warning-soft", "text-warning"],
    ] as const) {
      const { button, leads, done } = await band(tone);
      expect(classes(button)).toContain(band_);
      expect(classes(leads)).toContain(words);
      expect(classes(leads)).toContain("group-hover:underline");
      expect(classes(leads)).not.toContain("underline");
      await done();
    }
  });
});

function luminance(hex: string): number {
  const channels = [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16) / 255);
  const [r, g, b] = channels.map((c) => (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

function contrast(one: string, other: string): number {
  const [light, dark] = [luminance(one), luminance(other)].sort((a, b) => b - a);
  return (light! + 0.05) / (dark! + 0.05);
}

describe("the attention colours", () => {
  test("the words on the band stand out by 4.5 to 1 or better, in both looks", () => {
    for (const look of ["light", "dark"] as const) {
      expect(contrast(colour.onAttention[look], colour.attention[look])).toBeGreaterThanOrEqual(4.5);
    }
  });

  test("the style sheet holds the tokens' values in both looks", () => {
    const css = readFileSync(join(import.meta.dir, "../src/index.css"), "utf8").toLowerCase();
    for (const [name, token] of [
      ["--attention", colour.attention],
      ["--on-attention", colour.onAttention],
    ] as const) {
      expect(css).toContain(`${name}: ${token.light.toLowerCase()};`);
      expect(css).toContain(`${name}: ${token.dark.toLowerCase()};`);
    }
  });
});
