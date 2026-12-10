import { VirtaxError, type Client } from "@virtax/sdk";
import { outward } from "../src/internal/ids.js";
import { describeFailure, type Calls } from "./reach.js";

type Kind = "machine" | "point" | "disk" | "network" | "port" | "gateway" | "host" | "zone" | "certificate" | "store" | "key";

const makes: Record<string, { kind: Kind; word: string }> = {
  "Network.Create": { kind: "network", word: "network" },
  "Disk.Create": { kind: "disk", word: "disk" },
  "Disk.FromImage": { kind: "disk", word: "disk" },
  "Disk.FromUrl": { kind: "disk", word: "disk" },
  "Disk.Copy": { kind: "disk", word: "disk" },
  "Machine.Create": { kind: "machine", word: "machine" },
  "Machine.Capture": { kind: "point", word: "point" },
  "Port.Allocate": { kind: "port", word: "port" },
  "Gateway.Create": { kind: "gateway", word: "gateway" },
  "Host.Create": { kind: "host", word: "host" },
  "Zone.Create": { kind: "zone", word: "zone" },
  "Certificate.Given": { kind: "certificate", word: "certificate" },
  "Certificate.Issue": { kind: "certificate", word: "certificate" },
  "Secret.CreateStore": { kind: "store", word: "store" },
  "Access.CreateKey": { kind: "key", word: "key" },
};

export interface Thing {
  readonly kind: Kind;
  readonly id: string;
  readonly name: string;
}

function slug(words: string): string {
  return words.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
}

export class Made {
  readonly things: Thing[] = [];
  example = "setup";
  #cleaning: Promise<void> | undefined;
  readonly #calls: Calls;
  #closing = false;

  constructor(calls: Calls) {
    this.#calls = calls;
    calls.sending = (operation, request) => {
      const making = makes[operation];
      if (making === undefined) return request;
      if (this.#closing) {
        throw new VirtaxError({ class: "unavailable", code: "interrupted", proposed: true, message: "what the examples made is being removed, so nothing more is made" });
      }
      const described: Record<string, unknown> = { ...((request as { described?: Record<string, unknown> }).described ?? {}) };
      const given = typeof described["name"] === "string" && described["name"] !== "" ? (described["name"] as string) : making.word;
      described["name"] = given.startsWith("try-") ? given : `try-${slug(this.example)}-${given}`.slice(0, 128);
      return { ...request, described };
    };
    calls.onMade = (operation, answer) => {
      const making = makes[operation];
      if (making === undefined) return;
      const thing = (making.kind === "key" ? answer["key"] : answer) as { id?: string; name?: string } | undefined;
      if (thing?.id) this.things.push({ kind: making.kind, id: thing.id, name: thing.name ?? "" });
    };
  }

  cleanUp(client: Client, say: (line: string) => void): Promise<void> {
    this.#closing = true;
    this.#cleaning ??= this.#cleanUp(client, say);
    return this.#cleaning;
  }

  async #settled(): Promise<void> {
    const until = Date.now() + 10_000;
    while (Date.now() < until && [...this.#calls.pending.keys()].some((operation) => operation in makes)) {
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }

  async #cleanUp(client: Client, say: (line: string) => void): Promise<void> {
    await this.#settled();
    const done = new Set<string>();
    const left: string[] = [];
    let removed = 0;
    for (let pass = 0; pass < 3; pass += 1) {
      const todo = [...this.things].reverse().filter((thing) => !done.has(`${thing.kind} ${thing.id}`));
      if (todo.length === 0) break;
      for (const thing of todo) {
        const key = `${thing.kind} ${thing.id}`;
        done.add(key);
        try {
          await remove(client, thing);
          removed += 1;
        } catch (error) {
          if (!(error instanceof VirtaxError && error.failure.class === "missing")) left.push(`${thing.kind} ${thing.id} ${thing.name} (${describeFailure(error)})`);
        }
      }
    }
    say(`clean removed ${removed} of the ${this.things.length} things made`);
    for (const thing of left) say(`left behind: ${thing}`);
  }
}

async function stopped(client: Client, id: string): Promise<void> {
  await client.machine.stop(outward("machine", id), { force: true }).catch(() => undefined);
  const until = Date.now() + 60_000;
  while (Date.now() < until) {
    const phase = (await client.machine.get(outward("machine", id))).phase;
    if (phase === "stopped" || phase === "hibernated") return;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}

async function remove(client: Client, thing: Thing): Promise<void> {
  switch (thing.kind) {
    case "machine":
      await stopped(client, thing.id);
      await client.machine.remove(outward("machine", thing.id));
      return;
    case "point":
      return client.point.remove(outward("point", thing.id));
    case "disk":
      return client.disk.remove(outward("disk", thing.id));
    case "network":
      return client.network.remove(outward("network", thing.id));
    case "port":
      return client.port.release(outward("port", thing.id));
    case "gateway":
      return client.gateway.remove(outward("gateway", thing.id));
    case "host":
      return client.host.remove(outward("host", thing.id));
    case "zone":
      return client.zone.remove(outward("zone", thing.id));
    case "certificate":
      return client.certificate.remove(outward("certificate", thing.id));
    case "store":
      return client.secret.removeStore(outward("store", thing.id));
    case "key":
      return client.access.revokeKey(outward("key", thing.id));
  }
}

export function onInterrupt(cleanUp: () => Promise<void>, say: (line: string) => void): void {
  for (const [signal, code] of [
    ["SIGINT", 130],
    ["SIGTERM", 143],
  ] as const) {
    process.on(signal, () => {
      say(`\n${signal}: removing what was made`);
      void cleanUp().finally(() => process.exit(code));
    });
  }
}
