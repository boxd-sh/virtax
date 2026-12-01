import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { MachineId } from "@/api/types/machine";
import type { Point } from "@/api/types/model";
import { ByteCount } from "@/ui/byte-count";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { DataTable } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { listed } from "../disks/listed";
import { PointMark } from "../marks";
import { go, type Place } from "../places";
import { called, seen, shortened } from "../words";
import { forEachPoint, pointActions } from "./actions";
import { PointSheet, describeOn } from "./sheet";

export function Points({ place }: { place: Extract<Place, { at: "points" }> }) {
  const { narrowing, narrow, order, sort, only, keep } = listed(place, { by: "Name", going: "up" });
  const of: MachineId | undefined = only("machine");
  const [selected, select] = useState<Point[]>([]);

  const points = useKept(
    () => api.point.list({ of, labels: narrowing.labels, tags: narrowing.tags }),
    about.point,
    [of, JSON.stringify(narrowing.labels), narrowing.tags.join("\n")],
  );
  const listing = useKept(() => api.machine.list({}), about.machine, []);
  const machines: Placed[] = listing.state === "ready" ? listing.value.machines : [];
  const machine = (id: MachineId): string => {
    const found = machines.find((one) => one.id === id);
    if (found) return called(found, id);
    return listing.state === "ready" ? `${shortened(id)} removed` : shortened(id);
  };

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Points"
        count={points.state === "ready" ? points.value.points.length : undefined}
        says="A point records a machine at a single moment: its memory and all its disks, captured together. New machines can start from it."
      />
      <Behind since={points.behind} />
      <DataTable<Point>
        rows={points.state === "ready" ? { ...points, value: points.value.points } : points}
        noun={["point", "points"]}
        id={(point) => point.id}
        columns={[
          { heading: "Name", shows: (point) => called(point, point.id), sorts: (point) => called(point, point.id), waits: "word" },
          { heading: "Of machine", shows: (point) => machine(point.of), sorts: (point) => machine(point.of), waits: "word" },
          { heading: "State", shows: (point) => <PointMark point={point} />, waits: "mark" },
          { heading: "Kind", shows: (point) => point.shape.kind, sorts: (point) => point.shape.kind, waits: "word" },
          { heading: "Processors", shows: (point) => point.shape.cpus, sorts: (point) => point.shape.cpus, waits: "number", align: "end" },
          { heading: "Memory", shows: (point) => <ByteCount of={point.shape.memory} />, sorts: (point) => point.shape.memory, waits: "number", align: "end" },
          { heading: "Disks", shows: (point) => point.disks.length, sorts: (point) => point.disks.length, waits: "number", align: "end" },
          { heading: "Made", shows: (point) => <Moment at={new Date(point.made)} form="ago" />, sorts: (point) => new Date(point.made), waits: "word" },
          { heading: "Labels", shows: (point) => <Labels labels={point.labels} tags={point.tags} />, waits: "chips" },
        ]}
        order={order}
        sort={sort}
        open={(point) => go({ ...place, open: point.id })}
        actions={(point) =>
          pointActions(point, () => {
            describeOn(point.id);
            go({ ...place, open: point.id });
          })
        }
        each={forEachPoint}
        selected={selected}
        select={select}
        narrowing={narrowing}
        narrow={narrow}
        seen={seen(points.state === "ready" ? points.value.points : [])}
        more={
          <SelectField<MachineId>
            label="Machine"
            shape="menu"
            bare
            none="Any machine"
            options={machines.map((one) => ({ value: one.id, label: called(one, one.id) }))}
            chosen={of}
            choose={(next) => keep("machine", next)}
            triggerClassName="w-auto"
          />
        }
        narrowed={of !== undefined}
        empty={{
          title: "No points yet",
          says: "Capture a point from the sheet of a running, paused or hibernated machine. Its memory and disks are recorded together in an instant, without copying any data. New machines can start from the point where the original left off, as many times as you like.",
          first: { label: "Go to machines", does: () => go({ at: "machines" }) },
        }}
        again={points.again}
      />
      {place.open && <PointSheet key={place.open} id={place.open} />}
    </div>
  );
}
