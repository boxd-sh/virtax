import { useState } from "react";
import type { DnsRecord, ZoneId } from "@/api/types/names";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { StatusMark } from "@/ui/status";
import { DataTable, type Column, type Order } from "@/ui/table";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { ZoneMark } from "../marks";
import { close, go, type Place } from "../places";
import { described } from "./host-sheet";
import { RecordForm } from "./record-form";
import { forEachRecord, recordActions, zoneActions, type ZoneForm } from "./zone-actions";

let opening: { id: ZoneId; form: ZoneForm } | undefined;

export function openWith(id: ZoneId, form: ZoneForm, place: Extract<Place, { at: "zones" }>): void {
  opening = { id, form };
  go({ ...place, open: id });
}

function taken(id: ZoneId): ZoneForm | undefined {
  const form = opening?.id === id ? opening.form : undefined;
  opening = undefined;
  return form;
}

const columns: Column<DnsRecord>[] = [
  { heading: "Name", shows: (record) => record.name, sorts: (record) => record.name, waits: "id", mono: true },
  { heading: "Kind", shows: (record) => record.kind.toUpperCase(), sorts: (record) => record.kind, waits: "word" },
  { heading: "Values", shows: (record) => record.values.join(", "), waits: "line", mono: true },
  { heading: "Time to live", shows: (record) => `${record.ttl} s`, sorts: (record) => record.ttl, waits: "number", align: "end" },
  {
    heading: "Made by",
    shows: (record) => (record.by === "cluster" ? <StatusMark tone="resting" label="the cluster" /> : "you"),
    sorts: (record) => record.by,
    waits: "mark",
  },
];

const idOf = (record: DnsRecord) => `${record.name} ${record.kind}`;

export function ZoneSheet({ id }: { id: ZoneId }) {
  const zone = useKept(() => api.zone.get({ zone: id }), about.zone, [id]);
  const [doing, open] = useState<ZoneForm | undefined>(() => taken(id));
  const [order, sort] = useState<Order>({ by: "Name", going: "up" });
  const [selected, select] = useState<DnsRecord[]>([]);

  if (zone.state === "failed") {
    return (
      <Sheet title="Zone" close={close}>
        <Callout tone="problem" title="This zone could not be loaded">
          <Problem of={zone.failure} />
        </Callout>
      </Sheet>
    );
  }
  const it = zone.state === "ready" ? zone.value : undefined;
  const back = () => open(undefined);
  if (it && doing === "describe") return <Describe thing={it} title={`Name, labels and tags of ${it.domain}`} update={(as) => api.zone.update({ zone: it.id, ...as })} close={back} />;
  if (it && doing !== undefined && typeof doing === "object") return <RecordForm zone={it} record={doing.record} done={back} />;

  return (
    <Sheet
      title={it ? `${it.name ?? it.domain}` : "Zone"}
      id={it && <CopyText value={it.id} shorten />}
      mark={it && <ZoneMark zone={it} />}
      labels={it && described(it) && <Labels labels={it.labels} tags={it.tags} fit="all" />}
      actions={it && <ActionMenu actions={zoneActions(it, open)} />}
      breadth="wide"
      close={close}
    >
      <div className="flex flex-col gap-xl">
        {it && !it.delegated && (
          <Callout tone="warning" title="Hand the zone to the cluster">
            <div className="flex flex-col gap-s">
              <p>{`Until then, nothing in ${it.domain} resolves from outside, hosts in it are not ready, and certificates for its names cannot be proved over DNS. In the zone above ${it.domain}, wherever that domain is managed, add a name server (NS) record for ${it.domain} for each of these:`}</p>
              {it.nameServers.map((server) => (
                <CopyText key={server} value={server} showing="block" />
              ))}
              <p>This shows as handed to the cluster once the zone above answers with these name servers.</p>
            </div>
          </Callout>
        )}
        <Section title="The zone">
          <Details
            of={it}
            fields={{
              Domain: (one) => <CopyText value={one.domain} />,
              "Name servers": (one) => (
                <ul className="flex flex-col gap-hair">
                  {one.nameServers.map((server) => (
                    <li key={server}>
                      <CopyText value={server} />
                    </li>
                  ))}
                </ul>
              ),
            }}
          />
        </Section>
        <Section
          title="Records"
          says="The cluster answers with these records. It makes and maintains the records for hosts and for proving certificates itself; you only change your own."
          actions={
            it && (
              <Button size="small" does={() => open({ record: "new" })}>
                Add a record
              </Button>
            )
          }
        >
          {it && (
            <DataTable<DnsRecord>
              rows={{ state: "ready", value: it.records }}
              noun={["record", "records"]}
              id={idOf}
              columns={columns}
              order={order}
              sort={sort}
              actions={(record) => recordActions(it, record, open)}
              each={forEachRecord(it)}
              selected={selected}
              select={select}
              empty={{
                title: "No records yet",
                says: "A record is one answer the zone gives: an address for a name, an alias, a line of text or a mail server. The cluster adds records for hosts in this zone automatically.",
                first: { label: "Add a record", does: () => open({ record: "new" }) },
              }}
              again={zone.again}
            />
          )}
        </Section>
      </div>
    </Sheet>
  );
}
