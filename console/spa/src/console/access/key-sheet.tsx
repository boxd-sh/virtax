import { useState } from "react";
import type { ApiKey, KeyId } from "@/api/types/access";
import { failed } from "@/kit/failure";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Moment } from "@/ui/moment";
import { Problem } from "@/ui/problem";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { Behind, nudge, useKept } from "../current";
import { Describe } from "../describe";
import { close } from "../places";
import { called } from "../words";
import { keyActions } from "./key-actions";
import { KeyMark } from "./keys";

export function KeySheet({ id }: { id: KeyId }) {
  const keys = useKept(() => api.access.getKey({ key: id }), [], [id]);
  const key: ApiKey | undefined = keys.state === "ready" ? keys.value : undefined;
  const [describing, setDescribing] = useState(false);

  if (keys.state === "failed") {
    return (
      <Sheet title="API key" id={<CopyText value={id} />} close={close}>
        <div className="flex flex-col gap-m">
          <Problem of={keys.failure} />
          <p className="text-muted">Revoked keys are removed from this list. Each person sees only their own keys.</p>
        </div>
      </Sheet>
    );
  }
  if (key && describing) {
    return (
      <Describe
        thing={key}
        title={`Edit ${called(key, key.id)}`}
        update={async (as) => {
          const answer = await api.access.updateKey({ key: key.id, ...as });
          if (!failed(answer)) nudge();
          return answer;
        }}
        close={() => setDescribing(false)}
      />
    );
  }

  const actions = key
    ? keyActions(key).map((action) =>
        action === "line"
          ? action
          : {
              ...action,
              does: async () => {
                const answer = await action.does();
                if (!failed(answer)) close();
                return answer;
              },
            },
      )
    : [];

  return (
    <Sheet
      title={key ? called(key, key.id) : "API key"}
      id={<CopyText value={id} />}
      mark={key && <KeyMark of={key} />}
      labels={key && <Labels labels={key.labels} tags={key.tags} fit="all" />}
      actions={
        key && (
          <>
            <Button size="small" does={() => setDescribing(true)}>
              Edit name, labels and tags
            </Button>
            <ActionMenu actions={actions} />
          </>
        )
      }
      close={close}
    >
      <Behind since={keys.behind} />
      <Details<ApiKey>
        of={key}
        fields={{
          Made: (one) => <Moment at={new Date(one.made)} form="date" />,
          Expires: (one) => (one.expires ? <Moment at={new Date(one.expires)} form="date" /> : "never"),
          "Last used": (one) => (one.used ? <Moment at={new Date(one.used)} form="ago" /> : "never"),
          "May do": () => "everything you can do: the cluster has no roles yet, so every key can call every operation",
          Secret: () => "shown once, when the key was made; the cluster does not store the secret itself, so it cannot be shown again",
        }}
      />
    </Sheet>
  );
}
