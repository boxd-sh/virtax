// Counts how often the client asks for an address that refuses at once, for WITHIN ms of connect(), then ends:
//   direct REFUSING_PORT   nothing listens at 127.0.0.3 on that port: every connection is refused
//   proxied REFUSING_PORT  http_proxy names a proxy that answers every CONNECT with 502 (the parent counts them)
// Direct connections are counted by wrapping node:net's connect before the SDK is loaded (node sees it; bun does not,
// so for bun the processor time spent in the window tells instead: a client that asks again without a pause is busy).
import net from "node:net";
import { syncBuiltinESMExports } from "node:module";

const [mode, port, within] = process.argv.slice(2);
let connects = 0;
const real = net.connect;
net.connect = (...given) => {
  const to = typeof given[0] === "object" ? given[0] : { port: given[0], host: given[1] };
  if (String(to.port) === port) connects += 1;
  return real(...given);
};
syncBuiltinESMExports();
const { connect } = await import("virtax");
const { dialWith } = await import(process.versions.bun ? "../../src/internal/wire.ts" : "../../dist/internal/wire.js");
dialWith({ resolve: async (name) => [name], port: Number(port) });
const spent = process.cpuUsage();
void connect({ endpoint: "127.0.0.3", apiKey: "key-1" }).catch(() => {});
await new Promise((later) => setTimeout(later, Number(within)));
const { user, system } = process.cpuUsage(spent);
console.log(`asked ${mode === "direct" && !process.versions.bun ? connects : -1} busy ${Math.round((user + system) / 1000)}`);
process.exit(0);
