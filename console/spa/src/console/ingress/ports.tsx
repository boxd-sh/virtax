import { useState } from "react";
import type { PublicPort } from "@/api/types/ingress";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import type { Narrowing } from "@/ui/filter";
import { Labels } from "@/ui/labels";
import { Chip } from "@/ui/labels-field";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { go, replace, type Narrowed, type Place } from "../places";
import { seen } from "../words";
import { from } from "./blocks-field";
import { machineCalled, useMachineNames } from "./machine-name";
import { forEachPort, portActions, type PortForm } from "./port-actions";
import { NewPort } from "./port-new";
import { PortSheet } from "./port-sheet";

export function narrowingOf(narrowed: Narrowed | undefined): Narrowing {
  return { words: narrowed?.words ?? "", labels: narrowed?.labels ?? {}, tags: narrowed?.tags ?? [] };
}

export function orderOf(narrowed: Narrowed | undefined, first: string): Order {
  return { by: narrowed?.sort ?? first, going: narrowed?.going ?? "up" };
}

export function narrowedTo(narrowed: Narrowed | undefined, next: Narrowing): Narrowed {
  return { ...narrowed, words: next.words || undefined, labels: Object.keys(next.labels).length > 0 ? next.labels : undefined, tags: next.tags.length > 0 ? next.tags : undefined };
}

export function sortedBy(narrowed: Narrowed | undefined, next: Order): Narrowed {
  return { ...narrowed, sort: next.by, going: next.going };
}

export function useRanges() {
  return useKept(() => api.range.list({}), [], []);
}

export function MachineChip({ machine, remove }: { machine: string; remove: () => void }) {
  return (
    <Chip remove={remove} removeLabel="Remove">
      {`Machine ${machineCalled(machine)}`}
    </Chip>
  );
}

export function Ports({ place }: { place: Extract<Place, { at: "ports" }> }) {
  useMachineNames();
  const narrowing = narrowingOf(place.narrowed);
  const range = place.range;
  const machine = place.machine;
  const order = orderOf(place.narrowed, "Address");
  const [selected, setSelected] = useState<PublicPort[]>([]);
  const [forming, setForming] = useState<{ id: string; form: PortForm } | undefined>(undefined);

  const ports = useKept(
    () => api.port.list({ range, machine, labels: narrowing.labels, tags: narrowing.tags }),
    about.port,
    [range, machine, JSON.stringify(narrowing.labels), narrowing.tags.join(",")],
  );
  const rangesAnswer = useRanges();
  const ranges = rangesAnswer.state === "ready" ? rangesAnswer.value.ranges.filter((one) => one.use === "ports") : [];
  const first = () => go({ at: "ports", open: "new", range, narrowed: place.narrowed });
  const open = place.open;

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Public ports"
        count={ports.state === "ready" ? ports.value.ports.length : undefined}
        says="Ports on outside addresses, given out to you, that forward incoming traffic to a port on one of your machines."
        actions={
          <Button emphasis="primary" does={first}>
            New public port
          </Button>
        }
      />
      <Behind since={ports.behind} />
      <DataTable<PublicPort>
        rows={ports.state === "ready" ? { ...ports, value: ports.value.ports } : ports}
        noun={["public port", "public ports"]}
        id={(port) => port.id}
        columns={[
          { heading: "Address", shows: (port) => <CopyText value={`${port.address}:${port.port}`} />, sorts: (port) => `${port.address}:${port.port}`, waits: "id", mono: true },
          { heading: "Protocol", shows: (port) => port.protocol, sorts: (port) => port.protocol, waits: "word" },
          { heading: "Name", shows: (port) => port.name, sorts: (port) => port.name ?? "", waits: "word" },
          {
            heading: "Points at",
            shows: (port) => (port.to ? `${machineCalled(port.to.machine)} · ${port.to.net} · port ${port.to.port}` : "Nothing: incoming traffic is dropped"),
            waits: "line",
          },
          { heading: "Allowed from", shows: (port) => from(port.from), waits: "word" },
          { heading: "Range", shows: (port) => port.range, sorts: (port) => port.range, waits: "word", mono: true },
          { heading: "Made", shows: (port) => <Moment at={new Date(port.made)} form="ago" />, sorts: (port) => port.made, waits: "word" },
          { heading: "Labels", shows: (port) => <Labels labels={port.labels} tags={port.tags} />, waits: "chips" },
        ]}
        order={order}
        sort={(next) => replace({ ...place, narrowed: sortedBy(place.narrowed, next) })}
        open={(port) => {
          setForming(undefined);
          go({ ...place, open: port.id });
        }}
        actions={(port) =>
          portActions(port, (form) => {
            setForming({ id: port.id, form });
            go({ ...place, open: port.id });
          })
        }
        each={forEachPort}
        selected={selected}
        select={setSelected}
        narrowing={narrowing}
        narrow={(next) => replace({ ...place, narrowed: narrowedTo(place.narrowed, next) })}
        seen={seen(ports.state === "ready" ? ports.value.ports : [])}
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
          title: "No public ports yet",
          says: "A public port is a single TCP or UDP port on an outside address, given to you by the cluster. Traffic that arrives at it goes to a port on one of your machines, which sees the caller's own address. Many people share one address, each with ports of their own.",
          first: { label: "New public port", does: first },
        }}
        again={ports.again}
      />
      {open === "new" || (typeof open === "object" && "new" in open) ? (
        <NewPort machine={typeof open === "object" ? open.new.machine : undefined} />
      ) : (
        open && <PortSheet key={open} id={open} doing={forming?.id === open ? forming.form : undefined} />
      )}
    </div>
  );
}
