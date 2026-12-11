import { useState } from "react";
import type { SecretStore } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Callout } from "@/ui/callout";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { PairsField } from "@/ui/pairs-field";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { called } from "../words";

export function pairsReady(pairs: [string, string][]): true | string {
  const names = pairs.map(([name]) => name);
  const whole = pairs.every(([name, value]) => name !== "" && value !== "");
  return whole && new Set(names).size === names.length ? true : "Give every secret a name and a value";
}

export function replaceReady(pairs: [string, string][]): true | string {
  return pairs.length === 0 ? "Add at least one secret" : pairsReady(pairs);
}

export function encoded(pairs: [string, string][]): Record<string, Uint8Array> {
  const encoder = new TextEncoder();
  return Object.fromEntries(pairs.map(([name, value]) => [name, encoder.encode(value)]));
}

export function ReplaceAll({ store, close }: { store: SecretStore; close: () => void }) {
  const [start] = useState<[string, string][]>(() => store.secrets.map((name) => [name, ""]));
  const [pairs, setPairs] = useState<[string, string][]>(start);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const name = called(store, store.id);
  const gone = store.secrets.filter((secret) => !pairs.some(([kept]) => kept === secret));

  return (
    <Sheet title={`Replace all secrets of ${name}`} breadth="narrow" unsaved={JSON.stringify(pairs) !== JSON.stringify(start)} close={close}>
      <Form
        submit="Replace all secrets"
        ready={replaceReady(pairs)}
        does={async () => {
          const answer = await api.secret.setAll({ store: store.id, secrets: encoded(pairs) });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Replaced the secrets of ${name}` });
          close();
        }}
        cancel={close}
        failure={failure}
      >
        <Callout tone="warning" title="The store will hold exactly these secrets">
          <p>Every value is replaced, so type each again. Secrets left out are removed, unless something still refers to them.</p>
          {gone.length > 0 && <p className="mt-xs">{`These will be removed: ${gone.join(", ")}.`}</p>}
        </Callout>
        <PairsField<string>
          label="Secrets"
          named="Name"
          holds={pairs}
          set={setPairs}
          blank=""
          add="Add a secret"
          value={(now, set) => <TextField label="Value" holds={now} set={set} hidden mono />}
        />
      </Form>
    </Sheet>
  );
}
