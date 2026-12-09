import type { CredentialId, Described, Matching, Ref } from "./common.js";
import type { SecretRef } from "./secret.js";

/** A registry as the names of its images begin: its host and, when it has one, its port, such as `ghcr.io` or `registry.example.com:5000`. Docker Hub is `docker.io`. */
export type RegistryName = string;

/** A sign-in for one registry of private images, saved once and named wherever a disk is made from one of its images. Its password is never given back. */
export interface RegistryCredential extends Described {
  readonly id: CredentialId;
  readonly registry: RegistryName;
  readonly username: string;
  /** The secret the password is read from each time an image is fetched; absent when the password was given as words, which the cluster keeps. */
  readonly secret?: SecretRef;
  readonly made: Date;
}

export interface RegistryCredentials {
  /** Saves a sign-in for a registry. A password given as a secret is read from it each time an image is fetched, and the secret cannot be removed while the credential refers to it. */
  create(options: { registry: RegistryName; username: string; password: string | SecretRef } & Described): Promise<RegistryCredential>;
  get(credential: Ref<RegistryCredential>): Promise<RegistryCredential>;
  list(options?: Matching & { registry?: RegistryName }): Promise<RegistryCredential[]>;
  /** Changes what is given; the rest stays as it was. The registry never changes. */
  update(credential: Ref<RegistryCredential>, changes: { username?: string; password?: string | SecretRef } & Described): Promise<RegistryCredential>;
  /** Never refused: disks made with the credential keep what they hold. */
  remove(credential: Ref<RegistryCredential>): Promise<void>;
}
