// The protocol's definitions the package carries in its code (src/internal/descriptors.ts), made from the repository's
// .proto files as protobufjs loads them: the control API's, a host service's (virtax.cluster.Hosted) and the guest's
// (virtax.init.Guest). The SDK reads no file to know them, so that a program bundled with it, or made one executable,
// works where the package's files are not.
//
//   bun tools/descriptors.ts          writes src/internal/descriptors.ts
import { existsSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import protobuf from "protobufjs";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const repository = join(packageRoot, "..", "..");

/** The directories of the repository the .proto files are in, as ./protos copies them into the package. */
export const sources = ["control/api/proto", "machine/proto", "cluster/proto", "guest/init/proto"];

function resolve(target: string): string {
  const found = sources.map((source) => join(repository, source, target)).find((path) => existsSync(path));
  if (found === undefined) throw new Error(`no ${target} in ${sources.join(", ")}`);
  return found;
}

function loaded(files: string[]): protobuf.INamespace {
  const root = new protobuf.Root();
  root.resolvePath = (_origin, target) => resolve(target);
  root.loadSync(files, { keepCase: true });
  root.resolveAll();
  return root.toJSON();
}

/** Each set of definitions the SDK carries, by its name in src/internal/descriptors.ts. */
export function generated(): Record<"control" | "hosted" | "guest", protobuf.INamespace> {
  const control = readdirSync(resolve(join("virtax", "control")))
    .filter((file) => file.endsWith(".proto"))
    .sort()
    .map((file) => `virtax/control/${file}`);
  return {
    control: loaded([...control, "virtax/not_given.proto"]),
    hosted: loaded(["virtax/cluster/hosted.proto"]),
    guest: loaded(["virtax/init/guest.proto"]),
  };
}

/** The text of src/internal/descriptors.ts. */
export function written(): string {
  const sets = generated();
  const lines = [
    "// The protocol's definitions, as protobufjs loads them from the repository's .proto files: made by",
    "// tools/descriptors.ts (bun tools/descriptors.ts), not by hand. They are in the code, so that no file is read to",
    "// know them and a program bundled with the SDK works.",
    'import type { INamespace } from "protobufjs";',
    "",
  ];
  for (const [name, set] of Object.entries(sets)) {
    // As it is, in a raw template, which leaves its backslashes alone: the JSON may hold no backtick and no "${".
    const json = JSON.stringify(set);
    if (json.includes("`") || json.includes("${")) throw new Error(`the definitions of ${name} hold a backtick or a \${`);
    lines.push(`export const ${name}: INamespace = JSON.parse(String.raw\`${json}\`);`, "");
  }
  return lines.join("\n");
}

if (import.meta.main) writeFileSync(join(packageRoot, "src", "internal", "descriptors.ts"), written());
