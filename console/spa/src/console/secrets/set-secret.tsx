import { useState } from "react";
import type { SecretName, SecretStore } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Callout } from "@/ui/callout";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { called } from "../words";

export function SetSecret({ store, name, close }: { store: SecretStore; name?: SecretName; close: () => void }) {
  const [typed, setTyped] = useState("");
  const [value, setValue] = useState("");
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const typedName = name ?? typed;
  const replacing = name !== undefined || store.secrets.includes(typedName);

  return (
    <Sheet title={name ? `New value for ${name}` : `Add a secret to ${called(store, store.id)}`} breadth="narrow" unsaved={value !== ""} close={close}>
      <Form
        submit={replacing ? "Set new value" : "Add secret"}
        ready={typedName === "" ? "Type a name" : value === "" ? "Type a value" : true}
        does={async () => {
          const answer = await api.secret.set({ secret: { store: store.id, name: typedName }, value: new TextEncoder().encode(value) });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Set the secret ${typedName}` });
          close();
        }}
        cancel={close}
        failure={failure}
      >
        {name === undefined && (
          <TextField label="Name" holds={typed} set={setTyped} example="DATABASE_PASSWORD" mono hint="Machines and certificates refer to it by this name, together with its store." />
        )}
        {replacing && (
          <Callout tone="warning" title="This replaces the value the secret has">
            Everything that refers to the secret uses the new value from now on: a machine's command and anything started in it afterwards, a certificate, a registry sign-in. Processes that are already running keep the value they were given.
          </Callout>
        )}
        <TextField label="Value" holds={value} set={setValue} hidden mono lines="many" hint="Stored encrypted. It is not shown again, here or anywhere else." />
      </Form>
    </Sheet>
  );
}
