import type { Described, Matching, Ref, SecretName, StoreId, Update } from "./common.js";

export interface SecretStore extends Described {
  readonly id: StoreId;
  readonly secrets: readonly SecretName[];
}

export interface Secret {
  readonly store: StoreId;
  readonly name: SecretName;
  readonly set: Date;
  readonly usedBy: readonly string[];
}

export interface SecretRef {
  readonly store: StoreId;
  readonly name: SecretName;
}

export interface Secrets {
  createStore(options?: { secrets?: Readonly<Record<SecretName, string>> } & Described): Promise<SecretStore>;
  getStore(store: StoreId): Promise<SecretStore>;
  listStores(options?: Matching): Promise<SecretStore[]>;
  updateStore: Update<SecretStore>;
  removeStore(store: Ref<SecretStore>): Promise<void>;

  set(store: Ref<SecretStore>, name: SecretName, value: string | Uint8Array): Promise<Secret>;
  setAll(store: Ref<SecretStore>, secrets: Readonly<Record<SecretName, string>>): Promise<SecretStore>;
  get(secret: SecretRef): Promise<Secret>;
  list(store: Ref<SecretStore>): Promise<Secret[]>;
  remove(secret: SecretRef): Promise<void>;

  ref(store: Ref<SecretStore>, name: SecretName): SecretRef;
}
