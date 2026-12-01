import { hostServiceRuntime, type Client } from "@virtax/sdk";

export async function metadataService(client: Client): Promise<void> {
  const service = await client.hostService.get("metadata");
  console.log(service.address, service.image, service.config);
}

export async function whoIsCalling(remoteAddress: string): Promise<string> {
  const runtime = await hostServiceRuntime();
  const machine = await runtime.whoIs(remoteAddress);
  return machine ? `${machine.name} (${machine.id})` : "nobody we know";
}
