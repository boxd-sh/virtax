import { useMemo, useState, type ReactNode } from "react";
import type { Host } from "@/api/types/names";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { nothing, type Narrowing } from "@/ui/filter";
import { Chip } from "@/ui/labels-field";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { DataTable, type Column, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { HostMark } from "../marks";
import { go, replace, type Place } from "../places";
import { called, seen } from "../words";
import { forEachHost, hostActions } from "./host-actions";
import { NewHost } from "./host-new";
import { HostSheet, openWith } from "./host-sheet";
import { machineCalled, useMachineNames } from "./machine-name";
import { modeOf, modes } from "./modes";

export function useListed<P extends Place>(place: P, by: string, cleared?: Partial<P>) {
  const narrowed = place.narrowed;
  const narrowing: Narrowing = useMemo(() => ({ words: narrowed?.words ?? "", labels: narrowed?.labels ?? {}, tags: narrowed?.tags ?? [] }), [narrowed]);
  const order: Order = narrowed?.sort ? { by: narrowed.sort, going: narrowed.going ?? "up" } : { by, going: "up" };
  const narrow = (next: Narrowing) =>
    replace({
      ...place,
      ...(next === nothing ? cleared : {}),
      narrowed: { ...narrowed, words: next.words === "" ? undefined : next.words, labels: next.labels, tags: next.tags },
    } as P);
  const sort = (next: Order) => replace({ ...place, narrowed: { ...narrowed, sort: next.by, going: next.going } } as P);
  const asked = { labels: Object.keys(narrowing.labels).length > 0 ? narrowing.labels : undefined, tags: narrowing.tags.length > 0 ? narrowing.tags : undefined };
  const keys = [JSON.stringify(narrowing.labels), narrowing.tags.join("\n")];
  return { narrowing, narrow, order, sort, asked, keys };
}

const columns: Column<Host>[] = [
  { heading: "Name in DNS", shows: (host) => <CopyText value={host.hostname} />, sorts: (host) => host.hostname, waits: "id", mono: true },
  { heading: "State", shows: (host) => <HostMark host={host} />, sorts: (host) => (host.ready ? 1 : 0), waits: "mark" },
  { heading: "Mode", shows: (host) => modes[modeOf(host.mode)].label, sorts: (host) => host.mode, waits: "word" },
  { heading: "Points at", shows: (host) => `${machineCalled(host.to.machine)} · port ${host.to.port}`, waits: "line" },
  { heading: "Name", shows: (host) => host.name, sorts: (host) => host.name ?? "", waits: "word" },
  { heading: "Made", shows: (host) => <Moment at={new Date(host.made)} form="ago" />, sorts: (host) => new Date(host.made), waits: "word" },
  { heading: "Labels", shows: (host) => <Labels labels={host.labels} tags={host.tags} />, waits: "chips" },
];

const idOf = (host: Host) => host.id;

export function Hosts({ place }: { place: Extract<Place, { at: "hosts" }> }) {
  const { narrowing, narrow, order, sort, asked, keys } = useListed(place, "Name in DNS", { machine: undefined, certificate: undefined });
  const machine = place.machine;
  const certificate = place.certificate;
  const [selected, select] = useState<Host[]>([]);
  useMachineNames();

  const hosts = useKept(() => api.host.list({ machine, certificate, ...asked }), about.host, [machine, certificate, ...keys]);
  const shown = useKept(
    () => (certificate === undefined ? Promise.resolve(undefined) : api.certificate.get({ certificate })),
    about.certificate,
    [certificate],
  );

  const chips: ReactNode[] = [];
  if (machine !== undefined) {
    chips.push(
      <Chip key="machine" remove={() => replace({ ...place, machine: undefined })} removeLabel="Take away">
        {`Machine ${machineCalled(machine)}`}
      </Chip>,
    );
  }
  if (certificate !== undefined) {
    const it = shown.state === "ready" ? shown.value : undefined;
    chips.push(
      <Chip key="certificate" remove={() => replace({ ...place, certificate: undefined })} removeLabel="Take away">
        {`Certificate ${it ? called(it, it.id) : called({}, certificate)}`}
      </Chip>,
    );
  }

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Hosts"
        count={hosts.state === "ready" ? hosts.value.hosts.length : undefined}
        says="DNS names that reach a port on one of your machines, on ports 80 and 443, with a certificate the cluster obtains and renews for you."
        actions={
          <Button emphasis="primary" does={() => go({ at: "hosts", open: "new" })}>
            New host
          </Button>
        }
      />
      <Behind since={hosts.behind} />
      <DataTable<Host>
        rows={hosts.state === "ready" ? { ...hosts, value: hosts.value.hosts } : hosts}
        noun={["host", "hosts"]}
        id={idOf}
        columns={columns}
        order={order}
        sort={sort}
        open={(host) => go({ ...place, open: host.id })}
        actions={(host) => hostActions(host, (form) => openWith(host.id, form, place))}
        each={forEachHost}
        selected={selected}
        select={select}
        narrowing={narrowing}
        narrow={narrow}
        seen={seen(hosts.state === "ready" ? hosts.value.hosts : [])}
        more={chips.length > 0 ? chips : undefined}
        narrowed={chips.length > 0}
        empty={{
          title: "No hosts yet",
          says: "A host gives a DNS name, such as app.example.com, to a port on one of your machines. The machine can be reached by that name on ports 80 and 443. The cluster either ends TLS with a certificate it obtains for the name, or passes TLS through to the machine.",
          first: { label: "New host", does: () => go({ at: "hosts", open: "new" }) },
        }}
        again={hosts.again}
      />
      {place.open === "new" || (typeof place.open === "object" && "new" in place.open) ? (
        <NewHost machine={typeof place.open === "object" ? place.open.new.machine : undefined} />
      ) : (
        place.open && <HostSheet key={place.open} id={place.open} />
      )}
    </div>
  );
}
