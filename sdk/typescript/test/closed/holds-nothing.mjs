// A client of the fake that is closed while something of it would still be under way, and that says when it was
// closed: the process must then end by itself. Run by node (dist) and by bun (src), each through the package's name.
//   leader SILENT PORT  the leader the fake names is at SILENT, an address that never answers
//   known SILENT PORT   the API's own address is SILENT: the client never reaches a node
//   call SILENT PORT    a call is under way, to a node that takes it and never answers it
//   duplex SILENT PORT  the API's own address is SILENT, and the first call of its own is a command's (both ways)
//   proxied SILENT PORT SILENT is reached only through the proxy that http_proxy names; a call is answered through it
//   proxied6 SILENT PORT the same, through a proxy given by an IPv6 address
import { connect } from "virtax";
import { fake } from "virtax/testing";

const [mode, silentAt, port] = process.argv.slice(2);
const server = await fake(
  {
    "Cluster.Nodes": () => ({ controls: [{ name: "c-1", at: mode === "leader" ? silentAt : "127.0.0.1" }], members: [], leader: mode === "leader" ? "c-1" : "" }),
    "Network.List": () => (mode === "call" ? new Promise(() => {}) : { networks: [] }),
  },
  { address: "127.0.0.1", port: Number(port) },
);
const client = await connect({ endpoint: ["known", "duplex", "proxied", "proxied6"].includes(mode) ? silentAt : "api.virtax.example", apiKey: "key-1" });
if (mode.startsWith("proxied")) console.log(`answered ${(await client.network.list()).length}`);
if (mode === "duplex") {
  void client.machine.spawn("mch_m1", ["true"]).then((process) => process.exit).catch(() => {});
  await new Promise((later) => setTimeout(later, 200));
}
if (mode === "call") {
  void client.network.list().catch(() => {});
  await new Promise((later) => setTimeout(later, 200));
}
await client.close();
await server.close();
const held = typeof process.getActiveResourcesInfo === "function" ? process.getActiveResourcesInfo() : [];
console.log(`closed ${Date.now()} ${JSON.stringify(held)}`);
