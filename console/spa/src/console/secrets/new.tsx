import { useState } from "react";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { PairsField } from "@/ui/pairs-field";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go, here } from "../places";
import { called } from "../words";
import { encoded, pairsReady } from "./replace-all";

export function NewStore() {
  const [pairs, setPairs] = useState<[string, string][]>([]);
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const unsaved = pairs.length > 0 || (described.name ?? "") !== "" || Object.keys(described.labels ?? {}).length > 0 || (described.tags ?? []).length > 0;

  return (
    <Sheet title="New secret store" breadth="narrow" unsaved={unsaved} close={close}>
      <Form
        submit="Create store"
        ready={pairsReady(pairs)}
        does={async () => {
          const answer = await api.secret.createStore({ secrets: pairs.length > 0 ? encoded(pairs) : undefined, ...described });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Created the secret store ${called(answer, answer.id)}` });
          go({ at: "secrets", open: answer.id, narrowed: here().narrowed });
        }}
        cancel={close}
        failure={failure}
      >
        <Describing described={described} set={setDescribed} />
        <Section title="Secrets" says="Add secrets now or later. Each value is stored encrypted and never shown again.">
          <PairsField<string>
            label="Secrets"
            named="Name"
            holds={pairs}
            set={setPairs}
            blank=""
            add="Add a secret"
            value={(now, set) => <TextField label="Value" holds={now} set={set} hidden mono />}
            optional
          />
        </Section>
      </Form>
    </Sheet>
  );
}
