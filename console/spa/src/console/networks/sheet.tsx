import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { NetDevice, Network, NetworkId } from "@/api/types/model";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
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
import { PhaseMark } from "../marks";
import { close, go } from "../places";
import { called } from "../words";
import { networkActions } from "./actions";

type Joined = { machine: Placed; net: NetDevice };

let asked: NetworkId | undefined;

export function describeOn(id: NetworkId): void {
  asked = id;
}

function taken(id: NetworkId): boolean {
  const it = asked === id;
  asked = undefined;
  return it;
}

export function NetworkSheet({ id }: { id: NetworkId }) {
  const network = useKept(() => api.network.get({ network: id }), about.network, [id]);
  const [describing, setDescribing] = useState<boolean>(() => taken(id));
  const machines = useKept(
    () => api.machine.list({ network: id }),
    about.machine,
    [id],
  );
  const joined: Joined[] =
    machines.state === "ready"
      ? machines.value.machines.flatMap((machine) =>
          machine.shape.devices.flatMap((device) => (device.kind === "net" && device.network === id ? [{ machine, net: device }] : [])),
        )
      : [];
  const [order, setOrder] = useState<Order>({ by: "Machine", going: "up" });

  if (network.state === "failed") {
    return (
      <Sheet title="Network" id={<CopyText value={id} />} close={close}>
        <Callout tone="problem" title="This network could not be loaded">
          <Problem of={network.failure} />
        </Callout>
      </Sheet>
    );
  }
  const shown: Network | undefined = network.state === "ready" ? network.value : undefined;

  return (
    <Sheet
      title={shown ? called(shown, id) : "Network"}
      id={<CopyText value={id} />}
      labels={shown && <Labels labels={shown.labels} tags={shown.tags} fit="all" />}
      actions={shown && <ActionMenu actions={networkActions(shown, () => setDescribing(true))} />}
      close={close}
    >
      <div className="flex flex-col gap-xl">
        <Behind since={network.behind} />
        <div className="flex flex-col gap-xl">
          <Section title="Network">
            <Details<Network>
              of={shown}
              fields={{
                Id: (one) => <CopyText value={one.id} />,
                Machines: () => (machines.state === "ready" ? machines.value.machines.length : undefined),
              }}
            />
          </Section>
          <Section title="Machines on it" says="Each machine's net on this network, with its address. Addresses are unique across the whole cluster.">
            <DataTable<Joined>
              rows={machines.state === "ready" ? { ...machines, value: joined } : machines}
              noun={["net", "nets"]}
              id={(row) => `${row.machine.id}/${row.net.name}`}
              columns={[
                { heading: "Machine", shows: (row) => called(row.machine, row.machine.id), sorts: (row) => called(row.machine, row.machine.id), waits: "word" },
                { heading: "Phase", shows: (row) => <PhaseMark machine={row.machine} />, waits: "mark" },
                { heading: "Net", shows: (row) => row.net.name, sorts: (row) => row.net.name, waits: "word", mono: true },
                { heading: "Address", shows: (row) => row.net.address && <CopyText value={row.net.address} />, sorts: (row) => row.net.address ?? "", waits: "id", mono: true },
              ]}
              order={order}
              sort={setOrder}
              open={(row) => go({ at: "machines", open: row.machine.id, tab: "devices" })}
              empty={{
                title: "No machine is on this network",
                says: "A machine joins a network with a net, added when the machine is made or plugged in later from the machine's Devices.",
              }}
              again={machines.again}
            />
          </Section>
        </div>
      </div>
      {shown && describing && (
        <Describe thing={shown} title={`Name, labels and tags of ${called(shown, id)}`} update={(as) => api.network.update({ network: id, ...as })} close={() => setDescribing(false)} />
      )}
    </Sheet>
  );
}
