// Runs holds-nothing.mjs by RUNTIME in each of its modes against a listener that never answers, and answers how long
// each process went on after its client was closed. Shared by the bun test and by node.mjs (which runs it with node).
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
export const silent = "127.0.0.2";
export const modes = ["leader", "known", "call"];

/** A port free both on 127.0.0.1, for the fake, and on the silent address. */
async function freePort() {
  for (;;) {
    const port = await new Promise((resolve, reject) => {
      const server = createServer();
      server.once("error", reject);
      server.listen(0, "127.0.0.1", () => {
        const { port } = server.address();
        server.close(() => resolve(port));
      });
    });
    const free = await new Promise((resolve) => {
      const other = createServer();
      other.once("error", () => resolve(false));
      other.listen(port, silent, () => other.close(() => resolve(true)));
    });
    if (free) return port;
  }
}

/** The listener that never answers, at the silent address; ended by `end()`. */
async function neverAnswers(port) {
  const listener = spawn("python3", ["-I", `${here}never-answers.py`, silent, String(port)], { stdio: ["pipe", "pipe", "inherit"] });
  await new Promise((resolve, reject) => {
    listener.once("error", reject);
    listener.stdout.once("data", resolve);
  });
  return { end: () => listener.stdin.end() };
}

/** For each mode, how many ms the process of RUNTIME went on after its client was closed, and what it still held then. */
export async function afterClose(runtime) {
  const port = await freePort();
  const listener = await neverAnswers(port);
  try {
    const got = {};
    for (const mode of modes) {
      const child = spawn(runtime, [`${here}holds-nothing.mjs`, mode, silent, String(port)], { stdio: ["ignore", "pipe", "inherit"] });
      let said = "";
      child.stdout.on("data", (bytes) => (said += bytes));
      const ended = await new Promise((resolve) => child.once("exit", (code) => resolve({ code, at: Date.now() })));
      const closed = /closed (\d+) (.*)/.exec(said);
      got[mode] = closed ? { code: ended.code, after: ended.at - Number(closed[1]), held: closed[2] } : { code: ended.code, said };
    }
    return got;
  } finally {
    listener.end();
  }
}
