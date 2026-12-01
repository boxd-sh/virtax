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
  readonly challenge: "http-01" | "dns-01";
}

export type Issuer = CaIssuer | AcmeIssuer;

export interface Issuers {
  get(issuer: IssuerName): Promise<Issuer>;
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
  get(certificate: CertificateId): Promise<Certificate>;
  list(options?: { issuer?: IssuerName; covering?: string } & Matching): Promise<Certificate[]>;
  update: Update<Certificate>;
  ready(certificate: Ref<Certificate>): Promise<Certificate>;
  renew(certificate: Ref<Certificate>): Promise<Certificate>;
  remove(certificate: Ref<Certificate>): Promise<void>;
}
