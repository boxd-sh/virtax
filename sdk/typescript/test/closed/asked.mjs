// How often a client asks for an address that refuses at once, within WITHIN ms, directly and through a proxy that
// refuses every CONNECT (502): run by RUNTIME. Shared by the bun test and by node.mjs.
import { spawn } from "node:child_process";
import { createServer as httpServer } from "node:http";
import { createServer } from "node:net";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));

/** A port nothing listens on at 127.0.0.3: every connection to it is refused. */
async function refusingPort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.3", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

export async function asked(runtime, within = 3_000) {
  const port = await refusingPort();
  let connects = 0;
  const proxy = httpServer();
  proxy.on("connect", (_request, client) => {
    connects += 1;
    client.on("error", () => {});
    client.end("HTTP/1.1 502 Bad Gateway\r\n\r\n");
  });
  await new Promise((resolve) => proxy.listen(0, "127.0.0.1", resolve));
  const run = (mode, environment) =>
    new Promise((resolve) => {
      let said = "";
      const child = spawn(runtime, [`${here}asked-once-a-slice.mjs`, mode, String(port), String(within)], { stdio: ["ignore", "pipe", "inherit"], env: environment });
      child.stdout.on("data", (bytes) => (said += bytes));
      child.once("exit", () => resolve({ asked: Number(/asked (-?\d+)/.exec(said)?.[1] ?? NaN), busy: Number(/busy (\d+)/.exec(said)?.[1] ?? NaN) }));
    });
  const clean = { ...process.env };
  for (const name of ["grpc_proxy", "https_proxy", "http_proxy", "no_grpc_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY"]) delete clean[name];
  try {
    const direct = await run("direct", clean);
    const proxied = await run("proxied", { ...clean, http_proxy: `http://127.0.0.1:${proxy.address().port}` });
    return { direct: direct.asked, directBusy: direct.busy, proxied: connects, proxiedBusy: proxied.busy, within };
  } finally {
    proxy.closeAllConnections();
    proxy.close();
  }
}
