import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { NetName } from "@/api/types/machine";
import type { Egress as Allowed } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { called } from "../words";
import { EgressField } from "./egress-field";

export function Egress({ machine, net, back }: { machine: Placed; net: NetName; back: () => void }) {
  const name = called(machine, machine.id);
  const found = machine.shape.devices.find((device) => device.kind === "net" && device.name === net);
  const own: Allowed = found?.kind === "net" ? (found.egress ?? true) : true;
  const [egress, setEgress] = useState<Allowed>(own);
  const [failure, setFailure] = useState<Failure | undefined>();
  return (
    <Sheet title={`What ${net} of ${name} may send out`} breadth="narrow" close={back} unsaved={JSON.stringify(egress) !== JSON.stringify(own)}>
      <Form
        submit="Save"
        does={async () => {
          const answer = await api.machine.egress({ machine: machine.id, net, egress });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Saved what ${net} of ${name} may send out` });
          back();
        }}
        cancel={back}
        failure={failure}
      >
        <p className="text-body text-text">
          These rules only cover traffic to the outside. Machines on the same network can always reach each other, and incoming traffic is allowed or blocked by the public port or host it arrives through. Open connections that the new rules no longer allow are closed.
        </p>
        <EgressField holds={egress} set={setEgress} />
      </Form>
    </Sheet>
  );
}
