// The stand-in cluster of the sdk stage's dry run (sdk --stand-in): the TypeScript SDK's own testing fake of
// control, served on 127.0.0.1:7400, where both SDKs reach a control node by its address. It models control
// without machines, so what it cannot do (a guest's shell, its files' words) fails checks there; what the dry run
// proves is that both programs run to their end, every call returns within its bound, and the guard's lists.
//
//   bun run stand-in.ts          (from sdk/typescript of the same checkout; it ends on SIGTERM)
//   NIGHTLY_STAND_IN_HANG=Cluster.Version bun run stand-in.ts
import { spawnSync } from "node:child_process";
import { control } from "../../../../sdk/typescript/src/testing/control.ts";

// A command run inside a machine runs here, in /bin/sh, with what it was given: its words, its input and its
// variables. Nothing the programs run inside a machine is more than echo, cat and read.
// NIGHTLY_STAND_IN_HANG names a method (Cluster.Version) that is never answered: what a call that does not return
// looks like to the programs, which must fail it by its name and go on.
const hang = process.env["NIGHTLY_STAND_IN_HANG"];
const cluster = await control({
  address: "127.0.0.1",
  port: 7400,
  handlers: hang ? { [hang]: () => new Promise(() => {}) } : {},
  exec: ({ command, env, input }) => {
    const ran = spawnSync(command[0]!, command.slice(1), { input, env: { PATH: process.env["PATH"], ...env }, timeout: 10_000 });
    return { output: ran.stdout, errors: ran.stderr, code: ran.status ?? 1 };
  },
});
process.stdout.write("stand-in listening on 127.0.0.1:7400\n");
const stop = async () => {
  await cluster.close();
  process.exit(0);
};
process.on("SIGTERM", stop);
process.on("SIGINT", stop);
