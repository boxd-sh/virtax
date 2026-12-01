import { useState } from "react";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go, here } from "../places";
import { called } from "../words";

export function NewNetwork() {
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const gives = Boolean(described.name) || Object.keys(described.labels ?? {}).length > 0 || (described.tags ?? []).length > 0;
  return (
    <Sheet title="New network" breadth="narrow" unsaved={gives} close={close}>
      <Form
        submit="Create network"
        does={async () => {
          const answer = await api.network.create(described);
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Created the network ${called(answer, answer.id)}` });
          go({ at: "networks", open: answer.id, narrowed: here().narrowed });
        }}
        cancel={close}
        failure={failure}
      >
        <p>
          A network needs nothing more than an optional name. Machines join it with a net, added when a machine is made or plugged in later.
        </p>
        <Describing described={described} set={setDescribed} />
      </Form>
    </Sheet>
  );
}
