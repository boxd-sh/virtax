import * as grpc from "@grpc/grpc-js";
import * as loader from "@grpc/proto-loader";
import protobuf from "protobufjs";
import { lookup } from "node:dns/promises";
import { existsSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { VirtaxError, type FailureClass } from "../errors.js";
import { failure, type Detail } from "./failures.js";

export const apiPort = 7400;

export interface Dialer {
  resolve(name: string): Promise<string[]>;
  port: number;
}

const dns: Dialer = {
  async resolve(name) {
    return (await lookup(name, { all: true })).map((found) => found.address);
  },
  port: apiPort,
};

let dialer = dns;

export function dialWith(next: Dialer | undefined): void {
  dialer = next ?? dns;
}

const packageRoot = fileURLToPath(new URL("../../", import.meta.url));
const repository = join(packageRoot, "..", "..");
const protoRoots = [
  join(repository, "control", "api", "proto"),
  join(repository, "machine", "proto"),
  join(repository, "cluster", "proto"),
  join(packageRoot, "proto"),
].filter((root) => existsSync(root));

function resolve(target: string): string {
  const found = protoRoots.map((root) => join(root, target)).find((path) => existsSync(path));
  return found ?? join(protoRoots[0] ?? packageRoot, target);
}

function protoFiles(): string[] {
  const control = resolve(join("virtax", "control"));
  return readdirSync(control)
    .filter((file) => file.endsWith(".proto"))
    .sort()
    .map((file) => `virtax/control/${file}`);
}

export const conversion = { longs: Number, enums: String, defaults: true, oneofs: true } as const;

function load(): { root: protobuf.Root; definition: loader.PackageDefinition } {
  const root = new protobuf.Root();
  root.resolvePath = (_origin, target) => resolve(target);
  root.loadSync(protoFiles(), { keepCase: true });
  root.resolveAll();
  return { root, definition: loader.fromJSON(root.toJSON(), { keepCase: true, ...conversion }) };
}

let loaded: ReturnType<typeof load> | undefined;

export function protos(): ReturnType<typeof load> {
  loaded ??= load();
  return loaded;
}

export interface Method {
  readonly path: string;
  readonly requestStream: boolean;
  readonly responseStream: boolean;
  readonly requestSerialize: (value: unknown) => Buffer;
  readonly responseDeserialize: (bytes: Buffer) => unknown;
}

export function method(service: string, name: string): Method {
  const { definition } = protos();
  const full = Object.keys(definition).find((key) => key.startsWith("virtax.control.") && key.endsWith(`.${service}`) && !("format" in definition[key]!));
  const found = full === undefined ? undefined : (definition[full] as Record<string, Method>)[name];
  if (found === undefined) throw notInApi(`${service}.${name}`);
  return found;
}

export function notInApi(what: string): VirtaxError {
  return new VirtaxError({ class: "invalid", code: "not-in-api", proposed: true, message: `${what} is not in the control API yet` });
}

const classes: Partial<Record<grpc.status, FailureClass>> = {
  [grpc.status.INVALID_ARGUMENT]: "invalid",
  [grpc.status.PERMISSION_DENIED]: "forbidden",
  [grpc.status.NOT_FOUND]: "missing",
  [grpc.status.FAILED_PRECONDITION]: "conflict",
  [grpc.status.RESOURCE_EXHAUSTED]: "exhausted",
  [grpc.status.UNAVAILABLE]: "unavailable",
};

const statusType = protobuf.Root.fromJSON({
  nested: {
    google: {
      nested: {
        rpc: {
          nested: {
            Status: { fields: { code: { type: "int32", id: 1 }, message: { type: "string", id: 2 }, details: { rule: "repeated", type: "Any", id: 3 } } },
            Any: { fields: { type_url: { type: "string", id: 1 }, value: { type: "bytes", id: 2 } } },
          },
        },
      },
    },
  },
}).lookupType("google.rpc.Status");

function failureOf(error: grpc.ServiceError): VirtaxError {
  const cls = classes[error.code];
  const detail = detailOf(error.metadata?.get("grpc-status-details-bin")[0]);
  if (cls === undefined) {
    const code = (grpc.status[error.code] ?? "unknown").toLowerCase().replaceAll("_", "-");
    return new VirtaxError({ class: "unavailable", code, proposed: true, message: error.details || code });
  }
  return new VirtaxError(failure(cls, error.details, detail));
}

function detailOf(bytes: string | Buffer | undefined): Detail | undefined {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength === 0) return undefined;
  try {
    const parsed: unknown = JSON.parse(new TextDecoder().decode(bytes));
    if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) return { fields: parsed as Record<string, unknown> };
  } catch {}
  try {
    const status = statusType.toObject(statusType.decode(bytes)) as { details?: { type_url: string; value: Uint8Array }[] };
    const { root } = protos();
    for (const any of status.details ?? []) {
      const name = any.type_url.slice(any.type_url.lastIndexOf("/") + 1);
      const type = root.lookupType(name);
      return { type: name, fields: type.toObject(type.decode(any.value), { longs: Number, enums: String, defaults: true, oneofs: false }) };
    }
  } catch {}
  return undefined;
}

function hostPort(address: string, port: number): string {
  return address.includes(":") ? `[${address}]:${port}` : `${address}:${port}`;
}

export interface Cancel {
  signal?: AbortSignal | undefined;
}

export class Wire {
  readonly #endpoint: string;
  readonly #metadata: grpc.Metadata;
  readonly #clients = new Map<string, grpc.Client>();
  #known: string[] = [];
  #next = 0;
  #leader: string | undefined;
  #closed = false;

  constructor(endpoint: string, proof: string | undefined) {
    this.#endpoint = endpoint;
    this.#metadata = new grpc.Metadata();
    if (proof !== undefined) this.#metadata.set("authorization", `Bearer ${proof}`);
  }

  async open(): Promise<void> {
    this.#known = await dialer.resolve(this.#endpoint);
    if (this.#known.length === 0) {
      throw new VirtaxError({ class: "unavailable", code: "no-address", proposed: true, message: `${this.#endpoint} has no address` });
    }
    void this.findLeader();
  }

  async findLeader(): Promise<void> {
    try {
      const nodes = (await this.unary("Cluster", "Nodes", {})) as { controls?: { name: string; at: string }[]; leader?: string };
      const leader = nodes.controls?.find((control) => control.name === nodes.leader);
      this.#leader = leader?.at;
    } catch {
      this.#leader = undefined;
    }
  }

  #client(): grpc.Client {
    const address = this.#leader ?? this.#known[this.#next % this.#known.length];
    if (address === undefined) throw new VirtaxError({ class: "unavailable", code: "not-connected", proposed: true, message: "the client is not connected" });
    const target = hostPort(address, dialer.port);
    let client = this.#clients.get(target);
    if (client === undefined) {
      client = new grpc.Client(target, grpc.credentials.createInsecure());
      this.#clients.set(target, client);
    }
    return client;
  }

  #failed(error: grpc.ServiceError): VirtaxError {
    if (error.code === grpc.status.UNAVAILABLE && !error.metadata?.get("grpc-status-details-bin").length) {
      if (this.#leader !== undefined) this.#leader = undefined;
      else this.#next += 1;
      if (!this.#closed) void this.findLeader();
    }
    return failureOf(error);
  }

  #options(cancel?: Cancel): { call: grpc.CallOptions; signal: AbortSignal | undefined } {
    if (this.#closed) throw new VirtaxError({ class: "unavailable", code: "closed", proposed: true, message: "the client is closed" });
    return { call: {}, signal: cancel?.signal };
  }

  unary(service: string, name: string, request: object, cancel?: Cancel): Promise<any> {
    const found = method(service, name);
    const { call: options, signal } = this.#options(cancel);
    return new Promise((resolve, reject) => {
      const call = this.#client().makeUnaryRequest(found.path, found.requestSerialize, found.responseDeserialize, request, this.#metadata, options, (error, answer) => {
        signal?.removeEventListener("abort", abort);
        if (error) reject(this.#failed(error));
        else resolve(answer);
      });
      const abort = () => call.cancel();
      signal?.addEventListener("abort", abort, { once: true });
    });
  }

  upload(service: string, name: string, requests: AsyncIterable<object> | Iterable<object>, cancel?: Cancel): Promise<any> {
    const found = method(service, name);
    const { call: options, signal } = this.#options(cancel);
    return new Promise((resolve, reject) => {
      const call = this.#client().makeClientStreamRequest(found.path, found.requestSerialize, found.responseDeserialize, this.#metadata, options, (error, answer) => {
        signal?.removeEventListener("abort", abort);
        if (error) reject(this.#failed(error));
        else resolve(answer);
      });
      const abort = () => call.cancel();
      signal?.addEventListener("abort", abort, { once: true });
      void (async () => {
        try {
          for await (const request of requests) {
            if (!call.write(request)) await new Promise((drained) => call.once("drain", drained));
          }
          call.end();
        } catch (error) {
          call.cancel();
          reject(error);
        }
      })();
    });
  }

  stream(service: string, name: string, request: object, cancel?: Cancel): AsyncIterable<any> {
    const found = method(service, name);
    const { call: options, signal } = this.#options(cancel);
    const call = this.#client().makeServerStreamRequest(found.path, found.requestSerialize, found.responseDeserialize, request, this.#metadata, options);
    call.on("error", () => {});
    return this.#answers(call, signal);
  }

  duplex(service: string, name: string, cancel?: Cancel): Duplex {
    const found = method(service, name);
    const { call: options, signal } = this.#options(cancel);
    const call = this.#client().makeBidiStreamRequest(found.path, found.requestSerialize, found.responseDeserialize, this.#metadata, options);
    call.on("error", () => {});
    return {
      answers: this.#answers(call, signal),
      send: (request) =>
        new Promise<void>((resolve, reject) => {
          call.write(request, (error: Error | null | undefined) => (error ? reject(error) : resolve()));
        }),
      end: async () => {
        call.end();
      },
      cancel: () => call.cancel(),
    };
  }

  async *#answers(call: grpc.ClientReadableStream<unknown> | grpc.ClientDuplexStream<unknown, unknown>, signal: AbortSignal | undefined): AsyncGenerator<any> {
    const abort = () => call.cancel();
    signal?.addEventListener("abort", abort, { once: true });
    try {
      for await (const answer of call) yield answer;
    } catch (error) {
      if (signal?.aborted && (error as grpc.ServiceError).code === grpc.status.CANCELLED) return;
      throw this.#failed(error as grpc.ServiceError);
    } finally {
      signal?.removeEventListener("abort", abort);
      call.cancel();
    }
  }

  close(): void {
    this.#closed = true;
    for (const client of this.#clients.values()) client.close();
    this.#clients.clear();
  }
}

export interface Duplex {
  readonly answers: AsyncIterable<any>;
  send(request: object): Promise<void>;
  end(): Promise<void>;
  cancel(): void;
}
