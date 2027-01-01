import { afterEach, expect, test } from "bun:test";
import { spawnSync } from "node:child_process";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Control } from "../src/testing/control.js";
import { phasesTakingTime } from "./phases-take-time.js";

const root = join(import.meta.dir, "..");
const scratch = join(root, ".readme-check");
let cluster: Control | undefined;

afterEach(async () => {
  await cluster?.close();
  cluster = undefined;
  rmSync(scratch, { recursive: true, force: true });
});

/** Every ```ts block of the package's README, in order. */
function blocks(): string[] {
  return [...readFileSync(join(root, "README.md"), "utf8").matchAll(/^```ts\n([\s\S]*?)^```$/gm)].map((found) => found[1]!);
}

function written(): string[] {
  rmSync(scratch, { recursive: true, force: true });
  mkdirSync(scratch);
  const files = blocks().map((code, at) => {
    writeFileSync(join(scratch, `block-${at}.ts`), code);
    return `block-${at}.ts`;
  });
  // A block is a part of a program: a name it makes and does not use yet is no fault of it.
  writeFileSync(join(scratch, "tsconfig.json"), JSON.stringify({ extends: "../tsconfig.json", compilerOptions: { noUnusedLocals: false }, include: files }));
  return files;
}

test("the README's code type-checks against the package, as a program that imports virtax does", () => {
  const files = written();
  expect(files.length).toBe(1);
  const checked = spawnSync(join(root, "node_modules/.bin/tsc"), ["-p", join(scratch, "tsconfig.json")], { encoding: "utf8" });
  expect(checked.stdout + checked.stderr).toBe("");
  expect(checked.status).toBe(0);
});

test("the README's quick start runs to its end against the testing fake, with only VIRTAX_API and VIRTAX_API_KEY", async () => {
  const [tour] = written();
  // A start and a stop take time, as a real machine's do: a quick start that forgets a wait is refused.
  cluster = await phasesTakingTime(30);
  const before = { api: process.env["VIRTAX_API"], key: process.env["VIRTAX_API_KEY"] };
  process.env["VIRTAX_API"] = "api.virtax.example";
  process.env["VIRTAX_API_KEY"] = "key-1";
  const said: string[] = [];
  const log = console.log;
  console.log = (...args: unknown[]) => said.push(args.join(" "));
  try {
    await import(join(scratch, tour!));
  } finally {
    console.log = log;
    if (before.api === undefined) delete process.env["VIRTAX_API"];
    else process.env["VIRTAX_API"] = before.api;
    if (before.key === undefined) delete process.env["VIRTAX_API_KEY"];
    else process.env["VIRTAX_API_KEY"] = before.key;
  }
  expect(said).toEqual(["Linux fake 6.18.0 x86_64 GNU/Linux\n"]);
  expect([...cluster.state.machines.values()]).toEqual([]);
});
