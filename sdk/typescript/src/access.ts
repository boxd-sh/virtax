import { personOut } from "./internal/cluster.js";
import { time } from "./internal/convert.js";
import { Wire } from "./internal/wire.js";
import type { Described, KeyId, Matching, Ref, Update } from "./common.js";

export interface Person {
  readonly id: string;
  readonly email: string;
  readonly name?: string;
}

export interface Session {
  readonly token: string;
  readonly person: Person;
  readonly until: Date;
}

export interface ApiKey extends Described {
  readonly id: KeyId;
  readonly of: string;
  readonly made: Date;
  readonly expires?: Date;
  readonly used?: Date;
}

export interface Access {
  me(): Promise<{ person: Person; with: "session" | KeyId }>;
  signOut(): Promise<void>;

  createKey(options?: { expires?: Date } & Described): Promise<{ key: ApiKey; secret: string }>;
  listKeys(options?: Matching): Promise<ApiKey[]>;
  updateKey: Update<ApiKey>;
  revokeKey(key: Ref<ApiKey>): Promise<void>;

  approve(code: string): Promise<void>;
}

export async function signIn(options: { endpoint: string }): Promise<{ code: string; at: string; session: Promise<Session> }> {
  const wire = new Wire(options.endpoint, undefined);
  await wire.open();
  try {
    const pairing = await wire.unary("Access", "Pair", {});
    const session = wire
      .unary("Access", "Paired", { pairing: pairing["pairing"] })
      .then((answer): Session => ({ token: answer["token"], person: personOut(answer["person"]), until: time(answer["until"]) }))
      .finally(() => wire.close());
    return { code: pairing["code"], at: pairing["at"], session };
  } catch (error) {
    wire.close();
    throw error;
  }
}
