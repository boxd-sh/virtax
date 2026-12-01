import type { Placed } from "@/api/types/cluster";
import type { MachineId, NetName } from "@/api/types/machine";
import type { NetDevice } from "@/api/types/model";
import { NumberField } from "@/ui/number-field";
import { SelectField } from "@/ui/select-field";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { called } from "../words";

export type Aim = { machine?: MachineId; net?: NetName; port?: number };

export function netsOf(machine: Placed | undefined): NetDevice[] {
  return (machine?.shape.devices ?? []).filter((device): device is NetDevice => device.kind === "net");
}

export function aimed(aim: Aim): { machine: MachineId; net: NetName; port: number } | undefined {
  return aim.machine !== undefined && aim.net !== undefined && aim.port !== undefined ? { machine: aim.machine, net: aim.net, port: aim.port } : undefined;
}

type Props = { holds: Aim; set: (next: Aim) => void; nets: boolean; optional?: boolean };

export function MachinePortField(props: Props) {
  const all = useKept(() => api.machine.list({}), about.machine, []);
  return (
    <Awaits loading={all} waiting={<Skeleton shape="button" />}>
      {(value) => <Machines {...props} machines={value.machines} />}
    </Awaits>
  );
}

function Machines({ holds, set, nets, optional, machines }: Props & { machines: Placed[] }) {
  const machine = machines.find((one) => one.id === holds.machine);
  const its = netsOf(machine);
  return (
    <div className="flex flex-col gap-l">
      <SelectField<MachineId>
        label="Machine"
        shape="menu"
        none={optional ? "No machine for now" : undefined}
        options={machines.map((one) => ({ value: one.id, label: called(one, one.id), says: `${one.shape.kind}, ${one.phase}` }))}
        chosen={holds.machine}
        choose={(next) => set({ machine: next, net: netsOf(machines.find((one) => one.id === next))[0]?.name, port: holds.port })}
        hint={nets ? undefined : "The host reaches the machine through the address of its first net."}
        optional={optional}
      />
      {nets && holds.machine !== undefined && (
        <SelectField<NetName>
          label="Net"
          shape="menu"
          options={its.map((net) => ({ value: net.name, label: net.name, says: net.address }))}
          chosen={holds.net}
          choose={(next) => set({ ...holds, net: next })}
          hint={its.length === 0 ? "This machine has no nets, so nothing from outside can reach it." : "Which of the machine's network cards receives the traffic."}
        />
      )}
      {holds.machine !== undefined && (
        <NumberField label="Port on the machine" holds={holds.port} set={(port) => set({ ...holds, port })} least={1} most={65535} hint="The port the machine listens on." />
      )}
    </div>
  );
}
