import type { Placed } from "@/api/types/cluster";
import { useState } from "react";
import type { Gateway } from "@/api/types/gateways";
import type { MachineId } from "@/api/types/machine";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { called } from "../words";
import { gatewayCalled } from "./gateway-actions";
import { machineCalled, useMachineNames } from "./machine-name";

export function OciMachineField({ holds, set, optional }: { holds: MachineId | undefined; set: (machine: MachineId | undefined) => void; optional?: boolean }) {
  const all = useKept(() => api.machine.list({ kind: "oci" }), about.machine, []);
  return (
    <Awaits loading={all} waiting={<Skeleton shape="button" />}>
      {(value) => <OciMachines holds={holds} set={set} optional={optional} machines={value.machines.filter((one) => one.shape.kind === "oci")} />}
    </Awaits>
  );
}

function OciMachines({ holds, set, optional, machines }: { holds: MachineId | undefined; set: (machine: MachineId | undefined) => void; optional?: boolean; machines: Placed[] }) {
  return (
    <SelectField<MachineId>
      label="Machine"
      shape="menu"
      none={optional ? "No machine for now" : undefined}
      options={machines.map((one) => ({ value: one.id, label: called(one, one.id), says: one.phase }))}
      chosen={holds}
      choose={set}
      hint="Only an oci machine: an efi machine has no part of virtax inside it to answer SSH."
      optional={optional}
    />
  );
}

export function GatewayPoint({ gateway, done }: { gateway: Gateway; done: () => void }) {
  useMachineNames();
  const name = gatewayCalled(gateway);
  const [to, setTo] = useState<MachineId | undefined>(gateway.to);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title={`Point ${name} elsewhere`} unsaved={to !== gateway.to} close={done}>
      <Form
        submit="Save"
        does={async () => {
          const answer = await api.gateway.point({ gateway: gateway.id, to });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: to === undefined ? `${name} now points at nothing` : `${name} now points at ${machineCalled(to)}` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <p className="text-body text-muted">Open sessions on the machine it currently points at are ended. The host key stays the same, so clients that already trust the gateway keep trusting it.</p>
        <OciMachineField holds={to} set={setTo} optional />
      </Form>
    </Sheet>
  );
}
