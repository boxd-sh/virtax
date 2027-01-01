// Runs holds-nothing.mjs by RUNTIME in each of its modes against a listener that never answers, and answers how long
// each process went on after its client was closed. Shared by the bun test and by node.mjs (which runs it with node).
import { spawn } from "node:child_process";
import { createServer as httpServer } from "node:http";
import { connect as dial, createServer } from "node:net";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
export const silent = "127.0.0.2";
export const modes = ["leader", "known", "call", "duplex", "proxied", "proxied6"];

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

/** An HTTP CONNECT proxy, as a company network's: it reaches the silent address's port on 127.0.0.1, where the fake is. */
async function proxy(port, on = "127.0.0.1") {
  const asked = [];
  const server = httpServer();
  server.on("connect", (request, client, head) => {
    asked.push(request.url);
    const upstream = dial(port, "127.0.0.1", () => {
      client.write("HTTP/1.1 200 Connection Established\r\n\r\n");
      if (head.length > 0) upstream.write(head);
      upstream.pipe(client);
      client.pipe(upstream);
    });
    upstream.on("error", () => client.destroy());
    client.on("error", () => upstream.destroy());
  });
  await new Promise((resolve) => server.listen(0, on, resolve));
  const shown = on.includes(":") ? `[${on}]` : on;
  return { at: `http://${shown}:${server.address().port}`, asked, end: () => server.closeAllConnections() || server.close() };
}

/** For each mode, how many ms the process of RUNTIME went on after its client was closed, and what it still held then. */
export async function afterClose(runtime) {
  const port = await freePort();
  const listener = await neverAnswers(port);
  const through = await proxy(port);
  // A proxy given by an IPv6 address, as http://[::1]:port.
  const through6 = await proxy(port, "::1");
  try {
    const got = {};
    for (const mode of modes) {
      const environment = { ...process.env };
      for (const name of ["grpc_proxy", "https_proxy", "http_proxy", "no_grpc_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"]) delete environment[name];
      if (mode === "proxied") environment["http_proxy"] = through.at;
      if (mode === "proxied6") environment["http_proxy"] = through6.at;
      const before = through.asked.length + through6.asked.length;
      const child = spawn(runtime, [`${here}holds-nothing.mjs`, mode, silent, String(port)], { stdio: ["ignore", "pipe", "inherit"], env: environment });
      let said = "";
      child.stdout.on("data", (bytes) => (said += bytes));
      const ended = await new Promise((resolve) => child.once("exit", (code) => resolve({ code, at: Date.now() })));
      const closed = /closed (\d+) (.*)/.exec(said);
      const answered = /answered (\d+)/.exec(said);
      got[mode] = closed
        ? { code: ended.code, after: ended.at - Number(closed[1]), held: closed[2], answered: answered !== null, proxied: through.asked.length + through6.asked.length - before }
        : { code: ended.code, said };
    }
    return got;
  } finally {
    listener.end();
    through.end();
    through6.end();
  }
}
