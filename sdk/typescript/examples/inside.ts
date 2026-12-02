import type { Client, OciMachine } from "@virtax/sdk";

export async function lookInside(client: Client, machine: OciMachine): Promise<void> {
  const main = await client.machine.net(machine, "main");
  console.log(`${machine.name} is ${main.ip} (${main.mac}) on ${main.network}`);
  console.log("public ports", await client.port.list({ machine: machine.id }));
  console.log("hosts", await client.host.list({ machine: machine.id }));

  for (const device of (await client.machine.get(machine.id)).devices) {
    if (device.kind === "net") console.log(device.name, device.ip, device.traffic);
    else console.log(device.name, device.disk, (await client.disk.get(device.disk)).size, device.io);
  }

  const { code, output } = await client.machine.exec(machine, ["uname", "-a"], { timeout: 10 });
  console.log(code, new TextDecoder().decode(output));

  const shell = await client.machine.connect(machine, { terminal: { columns: 120, rows: 40 } });
  await shell.write("echo hello\nexit\n");
  for await (const chunk of shell.output) console.log(new TextDecoder().decode(chunk));
  console.log(await shell.exit);

  const postgres = await client.machine.tunnel(machine, 5432);
  await postgres.close();

  await client.machine.fs.write(machine, "/tmp/hello", "hello\n", { mode: 0o644 });
  console.log(await client.machine.fs.readText(machine, "/tmp/hello"), (await client.machine.fs.list(machine, "/tmp")).map((entry) => entry.name));
  for await (const line of client.machine.logs(machine, { tail: 20 })) console.log(line.at, line.line);

  await client.machine.setEnv(machine, "LOG_LEVEL", "debug");

  const serial = await client.machine.console(machine);
  await serial.close();
}
