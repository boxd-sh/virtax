import type { CertificateId, Described, Matching, Ref, Update } from "./common.js";
import type { SecretRef } from "./secret.js";

export type IssuerName = string;

export interface CaIssuer {
  readonly name: IssuerName;
  readonly kind: "ca";
  readonly days: number;
}

export interface AcmeIssuer {
  readonly name: IssuerName;
  readonly kind: "acme";
  readonly directory: string;
  readonly email?: string;
  /** The ways this issuer may prove a name, one or both. With both, a certificate is proven over DNS when every name of it lies in a zone handed to the cluster, which a wildcard needs, and over HTTP otherwise. */
  readonly challenges: readonly ("http-01" | "dns-01")[];
}

export type Issuer = CaIssuer | AcmeIssuer;

export interface Issuers {
  /** One issuer, and whether hosts get it when they name none. */
  get(issuer: IssuerName): Promise<Issuer & { readonly default: boolean }>;
  list(): Promise<{ issuers: Issuer[]; default?: IssuerName }>;
}

export interface Certificate extends Described {
  readonly id: CertificateId;
  readonly hostnames: readonly string[];
  readonly source:
    | { readonly kind: "secrets"; readonly certificate: SecretRef; readonly key: SecretRef }
    | { readonly kind: "issuer"; readonly issuer: IssuerName };
  readonly state: "pending" | "issued" | "failed" | "expired";
  readonly why?: string;
  readonly expires?: Date;
}

export interface Certificates {
  given(options: { certificate: SecretRef; key: SecretRef } & Described): Promise<Certificate>;
  issue(options: { hostnames: readonly string[]; issuer: IssuerName } & Described): Promise<Certificate>;
  get(certificate: Ref<Certificate>): Promise<Certificate>;
  list(options?: { issuer?: IssuerName; covering?: string } & Matching): Promise<Certificate[]>;
  update: Update<Certificate>;
  ready(certificate: Ref<Certificate>): Promise<Certificate>;
  renew(certificate: Ref<Certificate>): Promise<Certificate>;
  remove(certificate: Ref<Certificate>): Promise<void>;
}
