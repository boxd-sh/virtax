import { afterAll, beforeAll, describe, expect, spyOn, test } from "bun:test";
import { GlobalRegistrator } from "@happy-dom/global-registrator";
import type { Disk } from "../src/api/types/model";
import type { Column, Order } from "../src/ui/table";

const many = 10_000;
const budget = { firstRender: 750, sort: 500 };

type Kit = {
  React: typeof import("react");
  act: typeof import("react").act;
  createRoot: typeof import("react-dom/client").createRoot;
  DataTable: typeof import("../src/ui/table").DataTable;
  diskColumns: Column<Disk>[];
  disks: Disk[];
};

let kit: Kit;

beforeAll(async () => {
  GlobalRegistrator.register({ width: 1440, height: 900 });
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  const React = await import("react");
  const { createRoot } = await import("react-dom/client");
  const { DataTable } = await import("../src/ui/table");
  const { diskColumns } = await import("../src/console/disks/disks");
  const { seedRows } = await import("../src/api/fake/seed");
  const { night } = await import("../src/api/fake/night");
  const world = seedRows();
  night(world, many);
  kit = { React, act: React.act, createRoot, DataTable, diskColumns, disks: world.disks.slice(-many) };
});

afterAll(async () => {
  await GlobalRegistrator.unregister();
});

type Seen = { selected: Disk[]; opened: Disk[]; root: HTMLElement; unmount: () => void };

async function shown(rows: Disk[], order: Order = { by: "Name", going: "up" }): Promise<Seen> {
  const { React, act, createRoot, DataTable, diskColumns } = kit;
  const seen: Seen = { selected: [], opened: [], root: document.createElement("div"), unmount: () => {} };
  document.body.appendChild(seen.root);
  function Page() {
    const [selected, select] = React.useState<Disk[]>([]);
    const [sorted, sort] = React.useState(order);
    seen.selected = selected;
    return (
      <DataTable<Disk>
        rows={{ state: "ready", value: rows }}
        noun={["disk", "disks"]}
        id={(disk) => disk.id}
        columns={diskColumns}
        order={sorted}
        sort={sort}
        open={(disk) => seen.opened.push(disk)}
        each={[{ label: "Remove", does: async () => undefined }]}
        selected={selected}
        select={select}
        empty={{ title: "No disks", says: "None" }}
        again={() => {}}
      />
    );
  }
  const root = createRoot(seen.root);
  await act(async () => root.render(<Page />));
  seen.unmount = () => {
    act(() => root.unmount());
    seen.root.remove();
  };
  return seen;
}

function drawn(root: HTMLElement): number[] {
  return [...root.querySelectorAll("tbody tr[data-at]")].map((row) => Number(row.getAttribute("data-at")));
}

async function key(root: HTMLElement, name: string, shift = false) {
  const box = root.querySelector<HTMLElement>("[data-table-box]")!;
  await kit.act(async () => {
    box.dispatchEvent(new KeyboardEvent("keydown", { key: name, shiftKey: shift, bubbles: true }));
  });
}

async function press(element: Element, shift = false) {
  await kit.act(async () => {
    element.dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: shift }));
  });
}

function byName(rows: Disk[]): Disk[] {
  const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
  const name = (disk: Disk) => disk.name ?? disk.id;
  return [...rows].sort((a, b) => collator.compare(name(a), name(b)));
}

describe("a table of ten thousand rows", () => {
  test("draws only the window's worth of rows, and says how many there are", async () => {
    const seen = await shown(kit.disks);
    const rows = drawn(seen.root);
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.length).toBeLessThanOrEqual(Math.ceil(900 / 36) + 2 * 12 + 2);
    expect(seen.root.querySelector("table")?.getAttribute("aria-rowcount")).toBe(String(many + 1));
    const marked = [...seen.root.querySelectorAll("tbody tr[data-at]")].map((row) => row.getAttribute("aria-rowindex"));
    expect(marked).toEqual(rows.map((at) => String(at + 2)));
    seen.unmount();
  });

  test("select every one selects all ten thousand, drawn or not, and the bar counts them", async () => {
    const seen = await shown(kit.disks);
    await press(seen.root.querySelector("thead [role=checkbox]")!);
    expect(seen.selected.length).toBe(many);
    expect(document.body.textContent).toContain(`${many} disks selected`);
    await press(seen.root.querySelector("thead [role=checkbox]")!);
    expect(seen.selected.length).toBe(0);
    seen.unmount();
  });

  test("shift selects a span across rows that were never drawn", async () => {
    const seen = await shown(kit.disks);
    const body = seen.root.querySelector("tbody")!;
    await press(seen.root.querySelector("tbody tr[data-at='3'] [role=checkbox]")!);
    expect(seen.selected.length).toBe(1);

    const far = 6000;
    body.getBoundingClientRect = () => new DOMRect(0, -far * 36, 1000, many * 36);
    await kit.act(async () => {
      document.dispatchEvent(new Event("scroll"));
    });
    const now = drawn(seen.root);
    expect(now).toContain(far);
    expect(now).not.toContain(3);
    expect(now.length).toBeLessThanOrEqual(Math.ceil(900 / 36) + 2 * 12 + 2);

    await press(seen.root.querySelector(`tbody tr[data-at='${far}'] [role=checkbox]`)!, true);
    const order = byName(kit.disks);
    expect(seen.selected.length).toBe(far - 3 + 1);
    expect(new Set(seen.selected.map((disk) => disk.id))).toEqual(new Set(order.slice(3, far + 1).map((disk) => disk.id)));
    seen.unmount();
  });

  test("j and k move past the drawn rows, and the table scrolls to keep the row in view", async () => {
    const seen = await shown(kit.disks);
    const scrolled = spyOn(window, "scrollBy");
    const box = seen.root.querySelector<HTMLElement>("[data-table-box]")!;
    box.focus();
    const firstDrawn = drawn(seen.root).length;
    for (let step = 0; step < firstDrawn + 20; step++) await key(seen.root, "j");
    await key(seen.root, "k");
    const at = firstDrawn + 18;
    expect(scrolled).toHaveBeenCalled();
    await key(seen.root, "x");
    const order = byName(kit.disks);
    expect(seen.selected.map((disk) => disk.id)).toEqual([order[at]!.id]);
    await kit.act(async () => {
      box.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(seen.opened.map((disk) => disk.id)).toEqual([order[at]!.id]);
    scrolled.mockRestore();
    seen.unmount();
  });

  test(`opens within ${budget.firstRender} ms and sorts within ${budget.sort} ms on the fake's ten thousand disks`, async () => {
    const started = performance.now();
    const seen = await shown(kit.disks);
    const opened = performance.now() - started;
    const heading = [...seen.root.querySelectorAll<HTMLButtonElement>("thead button")].find((button) => button.textContent === "Size")!;
    const sorting = performance.now();
    await press(heading);
    const sorted = performance.now() - sorting;
    console.log(`virtax-console: ${many} disks open in ${opened.toFixed(0)} ms and sort in ${sorted.toFixed(0)} ms`);
    expect(drawn(seen.root)[0]).toBe(0);
    expect(opened).toBeLessThan(budget.firstRender);
    expect(sorted).toBeLessThan(budget.sort);
    seen.unmount();
  });
});

describe("asking a list again", () => {
  test("keeps the very rows that did not change, so that nothing is drawn again for them", async () => {
    const { shared } = await import("../src/console/current");
    const before = { disks: [{ id: "dsk_a", size: 1, labels: { run: "nightly" } }, { id: "dsk_b", size: 2 }, { id: "dsk_c", size: 3 }] };
    const same = structuredClone(before);
    expect(shared(before, same)).toBe(before);

    const moved = { disks: [{ id: "dsk_new", size: 9 }, structuredClone(before.disks[0]!), { ...before.disks[1]!, size: 5 }, structuredClone(before.disks[2]!)] };
    const kept = shared(before, moved);
    expect(kept).not.toBe(before);
    expect(kept).toEqual(moved);
    expect(kept.disks[1]).toBe(before.disks[0]!);
    expect(kept.disks[2]).not.toBe(before.disks[1]!);
    expect(kept.disks[3]).toBe(before.disks[2]!);
  });
});
