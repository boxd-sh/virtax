import { createServer } from "node:http";
import { hostServiceRuntime, type Client, type HostServiceRuntime } from "virtax";

export async function metadataService(client: Client): Promise<void> {
  const service = await client.hostService.get("metadata");
  console.log(service.address, service.image, service.config);
}

export async function whoIsCalling(remoteAddress: string, runtime?: HostServiceRuntime): Promise<string> {
  const asked = runtime ?? (await hostServiceRuntime());
  const machine = await asked.whoIs(remoteAddress);
  return machine ? `${machine.name} (${machine.id})` : "nobody we know";
}

export async function callersMetrics(runtime: HostServiceRuntime, remoteAddress: string): Promise<Uint8Array | undefined> {
  const machine = await runtime.whoIs(remoteAddress);
  if (machine === undefined) return undefined;
  return runtime.service(machine.id, "metrics").unary("/metrics.v1.Metrics/Snapshot", new Uint8Array());
}

function hostAndPort(listen: string): { host: string; port: number } {
  const at = listen.lastIndexOf(":");
  if (at > 0 && !listen.endsWith("]") && listen.indexOf(":") === at) return { host: listen.slice(0, at), port: Number(listen.slice(at + 1)) };
  return { host: listen.replace(/^\[|\]$/g, ""), port: 80 };
}

if (import.meta.main) {
  const runtime = await hostServiceRuntime();
  const { host, port } = hostAndPort(runtime.listen);
  createServer(async (request, response) => {
    const caller = (request.socket.remoteAddress ?? "").replace(/^::ffff:/, "");
    try {
      if (request.url === "/metrics") {
        const metrics = await callersMetrics(runtime, caller);
        response.writeHead(metrics ? 200 : 404).end(metrics ?? "nobody we know\n");
      } else {
        response.end(`${await whoIsCalling(caller, runtime)}\n`);
      }
    } catch (error) {
      response.writeHead(502).end(`${error instanceof Error ? error.message : String(error)}\n`);
    }
  }).listen(port, host, () => console.log(`who-is-calling listens on ${host}:${port}, config ${JSON.stringify(runtime.config)}`));
}
