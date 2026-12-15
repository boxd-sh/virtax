/** A cluster's id, as the cluster was given it. */
export type ClusterId = string;

/** A license as boxd gives it out: one short line of text that begins `virtax-lic1_`. Whoever has the text has the license: the SDK sends it and never logs it, keeps it or puts it in an error. */
export type LicenseText = string;

/** A license's own id: 32 hex digits. */
export type LicenseId = string;

/** Something a license adds. `usage-reports-opt-out`: the cluster's configuration may turn off the usage reports the cluster sends boxd. */
export type Feature = "usage-reports-opt-out";

/** Under which terms of virtax's own license boxd gave a license out. */
export type Terms = "noncommercial" | "small-company" | "evaluation" | "commercial";

/** Why a text is not taken as a license. */
export type Rejection = "not-a-license" | "newer-format" | "unknown-key" | "bad-signature" | "other-cluster" | "unbound-evaluation" | "bad-dates";

/** What a license names, read from its text and believed only once the text's signature holds. */
export interface License {
  readonly id: LicenseId;
  /** Whom boxd gave the license to, in the words boxd wrote into it. */
  readonly licensee: string;
  readonly issued: Date;
  /** The last instant the license stands as it was issued: it has expired from the instant after. */
  readonly expires: Date;
  /** For how many days after it expires the license still stands as before. */
  readonly grace: number;
  /** Not there when the license names none, or names terms this build does not know. */
  readonly terms?: Terms;
  /** The one cluster the license is for; it is for any cluster when not there. */
  readonly cluster?: ClusterId;
  /** The features it names that the answering node's build knows. */
  readonly features: readonly Feature[];
}

export type LicenseState = "none" | "valid" | "expiring-soon" | "grace" | "expired" | "rejected";

/** How the cluster stands with its license, as the node that answers tells it. */
export type Licensed =
  | { readonly state: "none" }
  | { readonly state: "valid" | "expiring-soon" | "grace" | "expired"; readonly license: License }
  | { readonly state: "rejected"; readonly why: Rejection };

/** The cluster's id, when it has one, and how it stands with its license; never the license's text. */
export type LicenseSeen = { readonly cluster?: ClusterId } & Licensed;

export interface Licenses {
  /** Makes the text the cluster's license, in place of the one it had. A text the cluster does not take is refused `not-taken`, with why; an expired license is installed like any other. */
  install(request: { text: LicenseText }): Promise<LicenseSeen>;
  /** How the cluster stands with its license today, with everything the license names. */
  get(): Promise<LicenseSeen>;
  /** The cluster has no license from now on; refused `no-license` when it has none. */
  remove(): Promise<LicenseSeen>;
}
