import { useState } from "react";
import type { SecretStore } from "@/api/types/model";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import type { Narrowing } from "@/ui/filter";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { go, replace, type Place } from "../places";
import { called, seen } from "../words";
import { forEachStore, storeActions, type StoreForm } from "./actions";
import { NewStore } from "./new";
import { openWith, StoreSheet } from "./sheet";

export function Stores({ place }: { place: Extract<Place, { at: "secrets" }> }) {
  const narrowed = place.narrowed ?? {};
  const narrowing: Narrowing = { words: narrowed.words ?? "", labels: narrowed.labels ?? {}, tags: narrowed.tags ?? [] };
  const order: Order = narrowed.sort ? { by: narrowed.sort, going: narrowed.going ?? "up" } : { by: "Name", going: "up" };
  const [selected, setSelected] = useState<SecretStore[]>([]);
  const labels = Object.keys(narrowing.labels).length > 0 ? narrowing.labels : undefined;
  const tags = narrowing.tags.length > 0 ? narrowing.tags : undefined;

  const stores = useKept(() => api.secret.listStores({ labels, tags }), about.store, [JSON.stringify(labels), JSON.stringify(tags)]);
  const all = stores.state === "ready" ? stores.value.stores : [];

  const toSheet = (store: SecretStore) => go({ at: "secrets", open: store.id, narrowed: place.narrowed });
  const open = (store: SecretStore, form: StoreForm) => {
    openWith(store.id, form);
    toSheet(store);
  };
  const toNew = () => go({ at: "secrets", open: "new", narrowed: place.narrowed });

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Secrets"
        count={stores.state === "ready" ? all.length : undefined}
        says="Secrets are stored encrypted, grouped in stores, and never shown again once set. Machines, certificates and registry sign-ins refer to them by name."
        actions={
          <Button emphasis="primary" does={toNew}>
            New secret store
          </Button>
        }
      />
      <Behind since={stores.behind} />
      <DataTable<SecretStore>
        rows={stores.state === "ready" ? { state: "ready", value: all } : stores}
        noun={["secret store", "secret stores"]}
        id={(store) => store.id}
        columns={[
          { heading: "Name", shows: (store) => called(store, store.id), sorts: (store) => called(store, store.id), waits: "word" },
          { heading: "Id", shows: (store) => <CopyText value={store.id} shorten />, waits: "id", mono: true },
          { heading: "Secrets", shows: (store) => store.secrets.length, sorts: (store) => store.secrets.length, waits: "number", align: "end" },
          { heading: "Made", shows: (store) => <Moment at={new Date(store.made)} form="ago" />, sorts: (store) => new Date(store.made), waits: "word" },
          { heading: "Labels", shows: (store) => <Labels labels={store.labels} tags={store.tags} />, waits: "chips" },
        ]}
        order={order}
        sort={(next) => replace({ ...place, narrowed: { ...place.narrowed, sort: next.by, going: next.going } })}
        open={toSheet}
        actions={(store) => storeActions(store, (form) => open(store, form))}
        each={forEachStore}
        selected={selected}
        select={setSelected}
        narrowing={narrowing}
        narrow={(next) =>
          replace({
            ...place,
            narrowed: { ...place.narrowed, words: next.words || undefined, labels: Object.keys(next.labels).length > 0 ? next.labels : undefined, tags: next.tags.length > 0 ? next.tags : undefined },
          })
        }
        seen={seen(all)}
        empty={{
          title: "No secret stores yet",
          says: "A secret store groups related secrets, such as the passwords and keys of one application. Secrets can be set but never read back: a machine receives them as variables or files, a certificate takes its key from one, and a registry sign-in its password.",
          first: { label: "New secret store", does: toNew },
        }}
        again={stores.again}
      />
      {place.open === "new" ? <NewStore /> : place.open && <StoreSheet key={place.open} id={place.open} />}
    </div>
  );
}
