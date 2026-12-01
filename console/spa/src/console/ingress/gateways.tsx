import { useState } from "react";
import type { Gateway } from "@/api/types/gateways";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { DataTable } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { go, replace, type Place } from "../places";
import { counted, seen } from "../words";
import { from } from "./blocks-field";
import { forEachGateway, gatewayActions, type GatewayForm } from "./gateway-actions";
import { NewGateway } from "./gateway-new";
import { GatewaySheet } from "./gateway-sheet";
import { machineCalled, useMachineNames } from "./machine-name";
import { MachineChip, narrowedTo, narrowingOf, orderOf, sortedBy, useRanges } from "./ports";

export function Gateways({ place }: { place: Extract<Place, { at: "gateways" }> }) {
  useMachineNames();
  const narrowing = narrowingOf(place.narrowed);
  const range = place.range;
  const machine = place.machine;
  const order = orderOf(place.narrowed, "Address");
  const [selected, setSelected] = useState<Gateway[]>([]);
  const [forming, setForming] = useState<{ id: string; form: GatewayForm } | undefined>(undefined);

  const gateways = useKept(
    () => api.gateway.list({ range, machine, labels: narrowing.labels, tags: narrowing.tags }),
    [...about.gateway, "machine-removed"],
    [range, machine, JSON.stringify(narrowing.labels), narrowing.tags.join(",")],
  );
  const rangesAnswer = useRanges();
  const ranges = rangesAnswer.state === "ready" ? rangesAnswer.value.ranges.filter((one) => one.use === "ports") : [];
  const first = () => go({ at: "gateways", open: "new", range, narrowed: place.narrowed });
  const open = place.open;

  return (
    <div className="flex flex-col">
      <PageHeading
        title="SSH gateways"
        count={gateways.state === "ready" ? gateways.value.gateways.length : undefined}
        says="Ports where the cluster answers SSH for a single oci machine. Any SSH client can open a shell, run commands, transfer files and forward ports inside it, signing in with a key you added."
        actions={
          <Button emphasis="primary" does={first}>
            New SSH gateway
          </Button>
        }
      />
      <Behind since={gateways.behind} />
      <DataTable<Gateway>
        rows={gateways.state === "ready" ? { ...gateways, value: gateways.value.gateways } : gateways}
        noun={["gateway", "gateways"]}
        id={(gateway) => gateway.id}
        columns={[
          { heading: "Address", shows: (gateway) => <CopyText value={`${gateway.address}:${gateway.port}`} />, sorts: (gateway) => `${gateway.address}:${gateway.port}`, waits: "id", mono: true },
          { heading: "Name", shows: (gateway) => gateway.name, sorts: (gateway) => gateway.name ?? "", waits: "word" },
          { heading: "Machine", shows: (gateway) => (gateway.to ? machineCalled(gateway.to) : "Nothing: every sign-in is refused"), sorts: (gateway) => (gateway.to ? machineCalled(gateway.to) : ""), waits: "word" },
          { heading: "Keys", shows: (gateway) => (gateway.keys.length === 0 ? "None: nobody can sign in" : counted(gateway.keys.length, "key", "keys")), sorts: (gateway) => gateway.keys.length, waits: "number" },
          { heading: "Allowed from", shows: (gateway) => from(gateway.from), waits: "word" },
          { heading: "Made", shows: (gateway) => <Moment at={new Date(gateway.made)} form="ago" />, sorts: (gateway) => gateway.made, waits: "word" },
          { heading: "Labels", shows: (gateway) => <Labels labels={gateway.labels} tags={gateway.tags} />, waits: "chips" },
        ]}
        order={order}
        sort={(next) => replace({ ...place, narrowed: sortedBy(place.narrowed, next) })}
        open={(gateway) => {
          setForming(undefined);
          go({ ...place, open: gateway.id });
        }}
        actions={(gateway) =>
          gatewayActions(gateway, (form) => {
            setForming({ id: gateway.id, form });
            go({ ...place, open: gateway.id });
          })
        }
        each={forEachGateway}
        selected={selected}
        select={setSelected}
        narrowing={narrowing}
        narrow={(next) => replace({ ...place, narrowed: narrowedTo(place.narrowed, next) })}
        seen={seen(gateways.state === "ready" ? gateways.value.gateways : [])}
        narrowed={range !== undefined || machine !== undefined}
        more={
          <>
            <div className="w-[180px]">
              <SelectField<string>
                label="Range"
                shape="menu"
                none="Any range"
                options={ranges.map((one) => ({ value: one.name, label: one.name }))}
                chosen={range}
                choose={(next) => replace({ ...place, range: next })}
                bare
              />
            </div>
            {machine !== undefined && <MachineChip machine={machine} remove={() => replace({ ...place, machine: undefined })} />}
          </>
        }
        empty={{
          title: "No SSH gateways yet",
          says: "An SSH gateway is a port on an outside address where the cluster itself answers SSH for one oci machine. Nothing has to run inside the machine, and it does not need a net. A person or a program signs in with one of the gateway's keys to open a shell, run commands, use sftp and scp, and forward ports.",
          first: { label: "New SSH gateway", does: first },
        }}
        again={gateways.again}
      />
      {open === "new" || (typeof open === "object" && "new" in open) ? (
        <NewGateway machine={typeof open === "object" ? open.new.machine : undefined} />
      ) : (
        open && <GatewaySheet key={open} id={open} doing={forming?.id === open ? forming.form : undefined} />
      )}
    </div>
  );
}
