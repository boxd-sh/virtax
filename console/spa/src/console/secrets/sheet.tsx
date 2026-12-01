import { useEffect, useState } from "react";
import type { SecretName, SecretStore, StoreId } from "@/api/types/model";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { close } from "../places";
import { called } from "../words";
import { forEachSecret, secretActions, storeActions, type StoreForm } from "./actions";
import { ReplaceAll } from "./replace-all";
import { SetSecret } from "./set-secret";

let starting: { id: StoreId; form: StoreForm } | undefined;

export function openWith(id: StoreId, form: StoreForm): void {
  starting = { id, form };
}

export function StoreSheet({ id }: { id: StoreId }) {
  const store = useKept(() => api.secret.getStore({ store: id }), about.store, [id]);
  const [doing, setDoing] = useState<StoreForm | undefined>(() => (starting?.id === id ? starting.form : undefined));
  const [order, setOrder] = useState<Order>({ by: "Name", going: "up" });
  const [selected, setSelected] = useState<SecretName[]>([]);

  useEffect(() => {
    starting = undefined;
  }, []);

  const open = (form: StoreForm) => setDoing(form);
  const shut = () => setDoing(undefined);

  if (store.state === "failed") {
    return (
      <Sheet title="Secret store" id={<CopyText value={id} />} close={close}>
        <Callout tone="problem" title="This secret store could not be loaded">
          <Problem of={store.failure} />
        </Callout>
      </Sheet>
    );
  }
  const shown: SecretStore | undefined = store.state === "ready" ? store.value : undefined;

  return (
    <Sheet
      title={shown ? called(shown, id) : "Secret store"}
      id={<CopyText value={id} />}
      labels={shown && <Labels labels={shown.labels} tags={shown.tags} fit="all" />}
      actions={
        shown && (
          <>
            <Button emphasis="primary" does={() => open("set")}>
              Add a secret
            </Button>
            <ActionMenu actions={storeActions(shown, open)} />
          </>
        )
      }
      close={close}
    >
      <Section title="Secrets" says="Only names are shown. Values can be set but never read back; to change one, set it again.">
        <Behind since={store.behind} />
        <DataTable<SecretName>
          rows={store.state === "ready" ? { state: "ready", value: store.value.secrets } : store}
          noun={["secret", "secrets"]}
          id={(name) => name}
          columns={[{ heading: "Name", shows: (name) => <CopyText value={name} />, sorts: (name) => name, waits: "word", mono: true }]}
          order={order}
          sort={setOrder}
          actions={(name) => (shown ? secretActions(shown, name, open) : [])}
          each={shown ? forEachSecret(shown) : undefined}
          selected={selected}
          select={setSelected}
          empty={{
            title: "No secrets in this store yet",
            says: "A secret has a name and a value. Once set, the value is stored encrypted and is only given to what refers to the secret by its store and name.",
            first: { label: "Add a secret", does: () => open("set") },
          }}
          again={store.again}
        />
      </Section>
      {shown && (doing === "set" || (typeof doing === "object" && "set" in doing)) && (
        <SetSecret store={shown} name={typeof doing === "object" ? doing.set : undefined} close={shut} />
      )}
      {shown && doing === "replace" && <ReplaceAll store={shown} close={shut} />}
      {shown && doing === "describe" && (
        <Describe thing={shown} title={`Name, labels and tags of ${called(shown, id)}`} update={(as) => api.secret.updateStore({ store: id, ...as })} close={shut} />
      )}
    </Sheet>
  );
}
