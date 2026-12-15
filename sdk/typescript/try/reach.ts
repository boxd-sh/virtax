import type * as grpc from "@grpc/grpc-js";
import { lookup } from "node:dns/promises";
import { isIP } from "node:net";
import { connect, VirtaxError, type Client } from "virtax";
import { apiPort, dialWith, outsidePort, proveWith, watchWith } from "../src/internal/wire.js";

export const examplesEndpoint = "api.virtax.example";

export interface Api {
  readonly name: string;
  readonly host: string;
  readonly port: number;
  readonly key: string | undefined;
}

export function api(): Api {
  const name = process.env["VIRTAX_API"];
  if (!name) {
    console.error("error: set VIRTAX_API to the control API's name, such as api.virtax.example.com, 10.20.63.10 or https://api.virtax.example.com (host:port also works)");
    process.exit(2);
  }
  if (outside(name)) return { name, host: name, port: outsidePort, key: process.env["VIRTAX_API_KEY"] || undefined };
  const at = name.lastIndexOf(":");
  const hasPort = at > 0 && !name.includes("]") && name.indexOf(":") === at;
  const host = hasPort ? name.slice(0, at) : name.replace(/^\[|\]$/g, "");
  const port = hasPort ? Number(name.slice(at + 1)) : apiPort;
  return { name, host, port, key: process.env["VIRTAX_API_KEY"] || undefined };
}

function outside(name: string): boolean {
  return name.startsWith("https://");
}

export function shown(target: Api): string {
  return outside(target.host) ? target.host : `${target.host}:${target.port}`;
}

async function addresses(name: string): Promise<string[]> {
  if (isIP(name)) return [name];
  return (await lookup(name, { all: true })).map((found) => found.address);
}

export async function reach(target: Api): Promise<Client> {
  if (!outside(target.host)) dialWith({
    resolve: (name) => addresses(name === examplesEndpoint ? target.host : name),
    port: target.port,
  });
  proveWith(target.key);
  return connect({ endpoint: target.host, ...(target.key !== undefined ? { apiKey: target.key } : {}) });
}

export interface Calls {
  readonly pending: Map<string, number>;
  readonly failedAt: WeakMap<VirtaxError, string>;
  answered: string | undefined;
  opening?: () => grpc.CallOptions | undefined;
  sending?: (operation: string, request: object) => object;
  onMade?: (operation: string, answer: Record<string, any>) => void;
  onFailed?: (operation: string) => void;
}

export function watchCalls(): Calls {
  const calls: Calls = { pending: new Map(), failedAt: new WeakMap(), answered: undefined };
  const done = (operation: string) => {
    const count = (calls.pending.get(operation) ?? 1) - 1;
    if (count <= 0) calls.pending.delete(operation);
    else calls.pending.set(operation, count);
  };
  watchWith({
    opening: () => calls.opening?.(),
    sending: (operation, request) => calls.sending?.(operation, request) ?? request,
    started: (operation) => calls.pending.set(operation, (calls.pending.get(operation) ?? 0) + 1),
    answered: (operation, answer) => {
      done(operation);
      calls.answered = operation;
      if (answer && typeof answer === "object") calls.onMade?.(operation, answer as Record<string, any>);
    },
    failed: (operation, error) => {
      done(operation);
      calls.failedAt.set(error, operation);
      calls.onFailed?.(operation);
    },
  });
  return calls;
}

export function describeFailure(error: unknown): string {
  if (error instanceof VirtaxError) {
    const { class: cls, code, message, ...fields } = error.failure as unknown as Record<string, unknown> & { class: string; code: string; message: string };
    delete fields["proposed"];
    const rest = Object.keys(fields).length > 0 ? ` ${JSON.stringify(fields)}` : "";
    return `${cls} ${code}: ${message}${rest}`;
  }
  return error instanceof Error ? `${error.name}: ${error.message}` : String(error);
}
