import * as grpc from "@grpc/grpc-js";
import protobuf from "protobufjs";
import { dialWith, protos } from "../src/internal/wire.js";

export type Handler = (call: any, callback?: grpc.sendUnaryData<unknown>) => unknown;
export type Handlers = Record<string, Handler>;

export interface Fake {
  readonly port: number;
  readonly calls: { method: string; request: unknown; authorization: string | undefined }[];
  close(): Promise<void>;
}

const statusRoot = protobuf.Root.fromJSON({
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
});

const codes = {
  invalid: grpc.status.INVALID_ARGUMENT,
  forbidden: grpc.status.PERMISSION_DENIED,
  missing: grpc.status.NOT_FOUND,
  conflict: grpc.status.FAILED_PRECONDITION,
  exhausted: grpc.status.RESOURCE_EXHAUSTED,
  unavailable: grpc.status.UNAVAILABLE,
} as const;

export class Failed extends Error {
  constructor(
    readonly cls: keyof typeof codes,
    readonly reason: string,
    readonly fields: object = {},
    readonly type?: string,
  ) {
    super(reason);
  }

  status(): grpc.ServiceError {
    const metadata = new grpc.Metadata();
    if (this.type === undefined) {
      metadata.set("grpc-status-details-bin", Buffer.from(JSON.stringify(this.fields)));
      return Object.assign(new Error(this.reason), { code: codes[this.cls], details: this.reason, metadata });
    }
    const { root } = protos();
    const detail = root.lookupType(this.type);
    const status = statusRoot.lookupType("google.rpc.Status");
    const bytes = status
      .encode(
        status.fromObject({
          code: codes[this.cls],
          message: this.reason,
          details: [{ type_url: `type.googleapis.com/${this.type}`, value: detail.encode(detail.fromObject(this.fields)).finish() }],
        }),
      )
      .finish();
    metadata.set("grpc-status-details-bin", Buffer.from(bytes));
    return Object.assign(new Error(this.reason), { code: codes[this.cls], details: this.reason, metadata });
  }
}

function services(): Map<string, grpc.ServiceDefinition> {
  const { definition } = protos();
  const found = new Map<string, grpc.ServiceDefinition>();
  for (const [name, value] of Object.entries(definition)) {
    if (!("format" in value)) found.set(name.slice(name.lastIndexOf(".") + 1), value as grpc.ServiceDefinition);
  }
  return found;
}

function unimplemented(name: string): grpc.ServiceError {
  return Object.assign(new Error(`${name} is not faked`), { code: grpc.status.UNIMPLEMENTED, details: `${name} is not faked`, metadata: new grpc.Metadata() });
}

function asStatus(error: unknown): grpc.ServiceError {
  if (error instanceof Failed) return error.status();
  const message = error instanceof Error ? error.message : String(error);
  return Object.assign(new Error(message), { code: grpc.status.INTERNAL, details: message, metadata: new grpc.Metadata() });
}

export async function fake(handlers: Handlers, at: { address?: string; port?: number; dial?: boolean } = {}): Promise<Fake> {
  const server = new grpc.Server();
  const calls: Fake["calls"] = [];
  for (const [service, definition] of services()) {
    const implementation: grpc.UntypedServiceImplementation = {};
    for (const [method, shape] of Object.entries(definition)) {
      const name = `${service}.${method}`;
      const handler = handlers[name];
      const record = (call: any, request: unknown) =>
        calls.push({ method: name, request, authorization: call.metadata.get("authorization")[0]?.toString() });
      if (!shape.requestStream && !shape.responseStream) {
        implementation[method] = async (call: any, callback: grpc.sendUnaryData<unknown>) => {
          record(call, call.request);
          if (!handler) return callback(unimplemented(name));
          try {
            callback(null, await handler(call));
          } catch (error) {
            callback(asStatus(error));
          }
        };
      } else if (shape.requestStream && !shape.responseStream) {
        implementation[method] = async (call: any, callback: grpc.sendUnaryData<unknown>) => {
          record(call, undefined);
          if (!handler) return callback(unimplemented(name));
          try {
            callback(null, await handler(call));
          } catch (error) {
            callback(asStatus(error));
          }
        };
      } else {
        implementation[method] = async (call: any) => {
          record(call, call.request);
          if (!handler) return call.emit("error", unimplemented(name));
          try {
            await handler(call);
            if (!call.writableEnded) call.end();
          } catch (error) {
            call.emit("error", asStatus(error));
          }
        };
      }
    }
    server.addService(definition, implementation);
  }
  const port = await new Promise<number>((resolve, reject) =>
    server.bindAsync(`${at.address ?? "127.0.0.1"}:${at.port ?? 0}`, grpc.ServerCredentials.createInsecure(), (error, bound) => (error ? reject(error) : resolve(bound))),
  );
  if (at.dial !== false) dialWith({ resolve: async () => [at.address ?? "127.0.0.1"], port });
  return {
    port,
    calls,
    close: () =>
      new Promise<void>((resolve) => {
        dialWith(undefined);
        server.tryShutdown(() => resolve());
        setTimeout(() => server.forceShutdown(), 100).unref();
      }),
  };
}
