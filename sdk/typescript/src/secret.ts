import type { Described, Matching, Ref, SecretName, StoreId, Update } from "./common.js";

export interface SecretStore extends Described {
  readonly id: StoreId;
  readonly secrets: readonly SecretName[];
}

export interface SecretRef {
  readonly store: StoreId;
  readonly name: SecretName;
}

/** What the cluster says of one secret: when its value was last set and what refers to it. Never its value. */
export interface Secret {
  readonly store: StoreId;
  readonly name: SecretName;
  /** When its value was last set, once the cluster keeps that. */
  readonly set?: Date;
  /** The ids of what refers to it now: machines, certificates, issuers and registry credentials. */
  readonly usedBy: readonly string[];
}

export interface Secrets {
  createStore(options?: { secrets?: Readonly<Record<SecretName, string>> } & Described): Promise<SecretStore>;
  getStore(store: Ref<SecretStore>): Promise<SecretStore>;
  listStores(options?: Matching): Promise<SecretStore[]>;
  updateStore: Update<SecretStore>;
  removeStore(store: Ref<SecretStore>): Promise<void>;

  set(store: Ref<SecretStore>, name: SecretName, value: string | Uint8Array): Promise<SecretStore>;
  setAll(store: Ref<SecretStore>, secrets: Readonly<Record<SecretName, string>>): Promise<SecretStore>;
  remove(secret: SecretRef): Promise<void>;

  /** When a secret was set and what refers to it; never its value. */
  get(secret: SecretRef): Promise<Secret>;
  /** The same of every secret in the store. */
  list(store: Ref<SecretStore>): Promise<Secret[]>;

  ref(store: Ref<SecretStore>, name: SecretName): SecretRef;
}
