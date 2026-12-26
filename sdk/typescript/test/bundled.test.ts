import { expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import * as descriptors from "../src/internal/descriptors.js";
import { generated } from "../tools/descriptors.js";

// The SDK knows the protocol from its code, not from files: a program bundled with it works where the package's files
// are not, and what the code holds is what the repository's .proto files say.

test("the definitions in the code are the .proto files' own (bun tools/descriptors.ts makes them again)", () => {
  const made = generated();
  for (const name of ["control", "hosted", "guest"] as const) expect([name, descriptors[name]]).toEqual([name, made[name]]);
});

test("a program bundled with the SDK makes its calls with no file of the package beside it", () => {
  const away = mkdtempSync(join(tmpdir(), "virtax-bundled-"));
  const src = join(import.meta.dir, "..", "src");
  const entry = join(away, "entry.ts");
  writeFileSync(
    entry,
    [
      `import { connect } from ${JSON.stringify(join(src, "index.ts"))};`,
      `import { control } from ${JSON.stringify(join(src, "testing", "control.ts"))};`,
      "const cluster = await control();",
      'const client = await connect({ endpoint: "api.virtax.example", apiKey: "key-1" });',
      'const made = await client.network.create({ name: "office" });',
      "const listed = await client.network.list();",
      "console.log(JSON.stringify({ made: made.name, listed: listed.length }));",
      "await client.close();",
      "await cluster.close();",
      "process.exit(0);",
    ].join("\n"),
  );
  try {
    const built = Bun.spawnSync(["bun", "build", entry, "--target=node", "--outfile", join(away, "program.mjs")], { stderr: "pipe" });
    expect([built.exitCode, built.stderr.toString()]).toEqual([0, ""]);
    rmSync(entry);
    const ran = Bun.spawnSync(["node", join(away, "program.mjs")], { cwd: away, stdout: "pipe", stderr: "pipe", timeout: 30_000 });
    expect([ran.exitCode, ran.stderr.toString()]).toEqual([0, ""]);
    expect(JSON.parse(ran.stdout.toString())).toEqual({ made: "office", listed: 1 });
  } finally {
    rmSync(away, { recursive: true, force: true });
  }
}, 60_000);
