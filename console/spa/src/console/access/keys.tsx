import { useState } from "react";
import type { ApiKey } from "@/api/types/access";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import type { Narrowing } from "@/ui/filter";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { StatusMark } from "@/ui/status";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { go, replace, type Place } from "../places";
import { called, seen } from "../words";
import { forEachKey, keyActions } from "./key-actions";
import { KeySheet } from "./key-sheet";
import { NewKey } from "./new-key";

export function KeyMark({ of }: { of: ApiKey }) {
  const over = of.expires !== undefined && new Date(of.expires).getTime() <= Date.now();
  return over ? <StatusMark tone="bad" label="expired" /> : <StatusMark tone="good" label="works" />;
}

export function Keys({ place }: { place: Extract<Place, { at: "keys" }> }) {
  const narrowed = place.narrowed ?? {};
  const narrowing: Narrowing = { words: narrowed.words ?? "", labels: narrowed.labels ?? {}, tags: narrowed.tags ?? [] };
  const order: Order = narrowed.sort ? { by: narrowed.sort, going: narrowed.going ?? "up" } : { by: "Made", going: "down" };
  const [selected, setSelected] = useState<ApiKey[]>([]);
  const labels = Object.keys(narrowing.labels).length > 0 ? narrowing.labels : undefined;
  const tags = narrowing.tags.length > 0 ? narrowing.tags : undefined;

  const me = useKept(() => api.access.me({}), [], []);
  const keys = useKept(() => api.access.listKeys({ labels, tags }), [], [JSON.stringify(labels), JSON.stringify(tags)]);
  const all = keys.state === "ready" ? keys.value.keys : [];
  const toNew = () => go({ at: "keys", open: "new", narrowed: place.narrowed });

  return (
    <div className="flex flex-col">
      <PageHeading
        title="API keys"
        count={keys.state === "ready" ? all.length : undefined}
        says={`Keys let programs call the cluster without anyone signing in, for example through the SDK or vx on a server. A key can do everything you can do.${ me.state === "ready" ? ` Only ${me.value.person.name ?? me.value.person.email} can see these keys.` : "" }`}
        actions={
          <Button emphasis="primary" does={toNew}>
            New key
          </Button>
        }
      />
      <Behind since={keys.behind} />
      <DataTable<ApiKey>
        rows={keys.state === "ready" ? { state: "ready", value: all } : keys}
        noun={["key", "keys"]}
        id={(key) => key.id}
        columns={[
          { heading: "Name", shows: (key) => called(key, key.id), sorts: (key) => called(key, key.id), waits: "word" },
          { heading: "Id", shows: (key) => <CopyText value={key.id} shorten />, waits: "id", mono: true },
          { heading: "State", shows: (key) => <KeyMark of={key} />, waits: "mark" },
          { heading: "Made", shows: (key) => <Moment at={new Date(key.made)} form="ago" />, sorts: (key) => new Date(key.made), waits: "word" },
          { heading: "Expires", shows: (key) => (key.expires ? <Moment at={new Date(key.expires)} form="ago" /> : "never"), sorts: (key) => key.expires ?? "", waits: "word" },
          { heading: "Last used", shows: (key) => (key.used ? <Moment at={new Date(key.used)} form="ago" /> : "never"), sorts: (key) => key.used ?? "", waits: "word" },
          { heading: "Labels", shows: (key) => <Labels labels={key.labels} tags={key.tags} />, waits: "chips" },
        ]}
        order={order}
        sort={(next) => replace({ ...place, narrowed: { ...place.narrowed, sort: next.by, going: next.going } })}
        open={(key) => go({ at: "keys", open: key.id, narrowed: place.narrowed })}
        actions={keyActions}
        each={forEachKey}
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
          title: "No API keys yet",
          says: "An API key lets a script, a service or vx on a server call the cluster as you, without anyone signing in. The secret is shown only once, when the key is made.",
          first: { label: "New key", does: toNew },
        }}
        again={keys.again}
      />
      {place.open === "new" ? <NewKey /> : place.open && <KeySheet key={place.open} id={place.open} />}
    </div>
  );
}
