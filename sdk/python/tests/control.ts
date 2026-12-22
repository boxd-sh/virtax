// The fake of control the TypeScript SDK's own tests use, served for the Python SDK's tests: on 127.0.0.1 at the port
// PORT names, with a command run inside a machine run here in /bin/sh. It says "listening" once it answers, and ends
// on SIGTERM.
import { spawnSync } from "node:child_process";
import { control } from "../../typescript/src/testing/control.ts";

const cluster = await control({
  address: "127.0.0.1",
  port: Number(process.env["PORT"]),
  exec: ({ command, env, input }) => {
    const ran = spawnSync(command[0]!, command.slice(1), { input, env: { PATH: process.env["PATH"], ...env }, timeout: 10_000 });
    return { output: ran.stdout, errors: ran.stderr, code: ran.status ?? 1 };
  },
});
process.stdout.write("listening\n");
process.on("SIGTERM", async () => {
  await cluster.close();
  process.exit(0);
});
