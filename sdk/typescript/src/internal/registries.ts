import type { Described, Matching, Ref } from "../common.js";
import type { RegistryCredential, RegistryCredentials, RegistryName } from "../registry.js";
import type { SecretRef } from "../secret.js";
import { describing, described, matching, present, ref, time } from "./convert.js";
import { inward, outward } from "./ids.js";
import { secretRefIn } from "./machines.js";
import type { Wire } from "./wire.js";

type W = Record<string, any>;

export function passwordIn(password: string | SecretRef): W {
  return typeof password === "string" ? { text: password } : { secret: secretRefIn(password) };
}

export function credentialOut(wire: W): RegistryCredential {
  return {
    ...described(wire),
    id: outward("credential", wire["id"]),
    registry: wire["registry"],
    username: wire["username"],
    ...(present(wire, "secret") && wire["secret"] ? { secret: { store: outward("store", wire["secret"]["store"]), name: wire["secret"]["name"] } } : {}),
    made: time(wire["made"]),
  };
}

export class RegistryCredentials$ implements RegistryCredentials {
  constructor(private readonly wire: Wire) {}

  async create(options: { registry: RegistryName; username: string; password: string | SecretRef } & Described): Promise<RegistryCredential> {
    const request: W = { registry: options.registry, username: options.username, ...passwordIn(options.password), ...describing(options) };
    return credentialOut(await this.wire.unary("RegistryCredential", "Create", request));
  }

  async get(credential: Ref<RegistryCredential>): Promise<RegistryCredential> {
    return credentialOut(await this.wire.unary("RegistryCredential", "Get", { credential: inward("credential", ref(credential)) }));
  }

  async list(options: Matching & { registry?: RegistryName } = {}): Promise<RegistryCredential[]> {
    const request: W = matching(options);
    if (options.registry !== undefined) request["registry"] = options.registry;
    return ((await this.wire.unary("RegistryCredential", "List", request))["credentials"] ?? []).map(credentialOut);
  }

  async update(credential: Ref<RegistryCredential>, changes: { username?: string; password?: string | SecretRef } & Described): Promise<RegistryCredential> {
    const request: W = { credential: inward("credential", ref(credential)), ...describing(changes) };
    if (changes.username !== undefined) request["username"] = changes.username;
    if (changes.password !== undefined) Object.assign(request, passwordIn(changes.password));
    return credentialOut(await this.wire.unary("RegistryCredential", "Update", request));
  }

  async remove(credential: Ref<RegistryCredential>): Promise<void> {
    await this.wire.unary("RegistryCredential", "Remove", { credential: inward("credential", ref(credential)) });
  }
}
