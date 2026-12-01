import { useState } from "react";
import type { Zone } from "@/api/types/names";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { DataTable, type Column } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { ZoneMark } from "../marks";
import { go, type Place } from "../places";
import { seen } from "../words";
import { useListed } from "./hosts";
import { forEachZone, zoneActions } from "./zone-actions";
import { NewZone } from "./zone-new";
import { ZoneSheet, openWith } from "./zone-sheet";

const columns: Column<Zone>[] = [
  { heading: "Domain", shows: (zone) => <CopyText value={zone.domain} />, sorts: (zone) => zone.domain, waits: "id", mono: true },
  { heading: "State", shows: (zone) => <ZoneMark zone={zone} />, sorts: (zone) => (zone.delegated ? 1 : 0), waits: "mark" },
  { heading: "Records", shows: (zone) => zone.records.length, sorts: (zone) => zone.records.length, waits: "number", align: "end" },
  { heading: "Name", shows: (zone) => zone.name, sorts: (zone) => zone.name ?? "", waits: "word" },
  { heading: "Made", shows: (zone) => <Moment at={new Date(zone.made)} form="ago" />, sorts: (zone) => new Date(zone.made), waits: "word" },
  { heading: "Labels", shows: (zone) => <Labels labels={zone.labels} tags={zone.tags} />, waits: "chips" },
];

const idOf = (zone: Zone) => zone.id;

export function Zones({ place }: { place: Extract<Place, { at: "zones" }> }) {
  const { narrowing, narrow, order, sort, asked, keys } = useListed(place, "Domain");
  const [selected, select] = useState<Zone[]>([]);
  const zones = useKept(() => api.zone.list({ ...asked }), about.zone, keys);

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Zones"
        count={zones.state === "ready" ? zones.value.zones.length : undefined}
        says="Domains the cluster answers DNS for, including every name under them."
        actions={
          <Button emphasis="primary" does={() => go({ at: "zones", open: "new" })}>
            New zone
          </Button>
        }
      />
      <Behind since={zones.behind} />
      <DataTable<Zone>
        rows={zones.state === "ready" ? { ...zones, value: zones.value.zones } : zones}
        noun={["zone", "zones"]}
        id={idOf}
        columns={columns}
        order={order}
        sort={sort}
        open={(zone) => go({ ...place, open: zone.id })}
        actions={(zone) => zoneActions(zone, (form) => openWith(zone.id, form, place))}
        each={forEachZone}
        selected={selected}
        select={select}
        narrowing={narrowing}
        narrow={narrow}
        seen={seen(zones.state === "ready" ? zones.value.zones : [])}
        empty={{
          title: "No zones yet",
          says: "A zone is a domain, such as example.com, that the cluster answers DNS for. Hosts with names in it have their records kept for them, and certificates for its names, including wildcards, can be proved over DNS. To hand a zone to the cluster, add name server records in the zone above it.",
          first: { label: "New zone", does: () => go({ at: "zones", open: "new" }) },
        }}
        again={zones.again}
      />
      {place.open === "new" ? <NewZone /> : place.open && <ZoneSheet key={place.open} id={place.open} />}
    </div>
  );
}
