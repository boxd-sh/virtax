import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { NetName } from "@/api/types/machine";
import type { InternalName } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { ListField } from "@/ui/list-field";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { called } from "../words";

export const namesHint = "The full name other machines will look up, such as db or db.backend.internal. Several machines can share a name; a lookup returns all of them.";

export function Names({ machine, net, back }: { machine: Placed; net: NetName; back: () => void }) {
  const name = called(machine, machine.id);
  const found = machine.shape.devices.find((device) => device.kind === "net" && device.name === net);
  const own: InternalName[] = found?.kind === "net" ? (found.names ?? []) : [];
  const [names, setNames] = useState<InternalName[]>(own);
  const [failure, setFailure] = useState<Failure | undefined>();
  return (
    <Sheet title={`Names of ${net} of ${name}`} breadth="narrow" close={back} unsaved={JSON.stringify(names) !== JSON.stringify(own)}>
      <Form
        submit="Save"
        does={async () => {
          const answer = await api.machine.names({ machine: machine.id, net, names });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Saved the names of ${net} of ${name}` });
          back();
        }}
        cancel={back}
        failure={failure}
      >
        <p className="text-body text-text">Machines on the same network can find this net by these names. Machines on other networks cannot.</p>
        <ListField label="Names" holds={names} set={setNames} add="Add a name" example="db" hint={namesHint} optional mono />
      </Form>
    </Sheet>
  );
}
