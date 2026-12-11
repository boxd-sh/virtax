import type { Described, Matching, Ref, Update, ZoneId } from "./common.js";

export interface Zone extends Described {
  readonly id: ZoneId;
  readonly domain: string;
  readonly nameServers: readonly string[];
  readonly delegated: boolean;
  readonly records: readonly DnsRecord[];
}

export type RecordKind = "a" | "aaaa" | "cname" | "txt" | "mx" | "caa";

export interface DnsRecord {
  readonly name: string;
  readonly kind: RecordKind;
  readonly values: readonly string[];
  readonly ttl: number;
  readonly by: "cluster" | "caller";
}

export type RecordToSet = Omit<DnsRecord, "by" | "ttl"> & { readonly ttl?: number };

export interface Zones {
  create(options: { domain: string } & Described): Promise<Zone>;
  get(zone: Ref<Zone>): Promise<Zone>;
  list(options?: Matching): Promise<Zone[]>;
  update: Update<Zone>;
  set(zone: Ref<Zone>, record: RecordToSet): Promise<Zone>;
  unset(zone: Ref<Zone>, name: string, kind: RecordKind): Promise<Zone>;
  remove(zone: Ref<Zone>): Promise<void>;
}
