import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Point } from "@/api/types/model";
import { Button } from "@/ui/button";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { DataTable, type Column, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { PointMark } from "../marks";
import { go } from "../places";
import { forEachPoint } from "../points/actions";
import { called } from "../words";
import { doing } from "./actions";

const pointId = (point: Point) => point.id;

const columns: Column<Point>[] = [
  { heading: "Name", shows: (point) => called(point, point.id), sorts: (point) => called(point, point.id), waits: "word" },
  { heading: "State", shows: (point) => <PointMark point={point} />, waits: "mark" },
  { heading: "Disks", shows: (point) => point.disks.length, waits: "number", align: "end" },
  { heading: "Made", shows: (point) => <Moment at={new Date(point.made)} form="ago" />, sorts: (point) => point.made, waits: "word" },
  { heading: "Labels", shows: (point) => <Labels labels={point.labels} tags={point.tags} />, waits: "chips" },
];

export function MachinePoints({ machine }: { machine: Placed }) {
  const points = useKept(() => api.point.list({ of: machine.id }), about.point, [machine.id]);
  const [order, setOrder] = useState<Order>({ by: "Made", going: "down" });
  const [selected, setSelected] = useState<Point[]>([]);
  const capture = () => doing(machine.id, "capture", "points");
  return (
    <div className="flex flex-col gap-l">
      <div className="flex items-center justify-between gap-l">
        <p className="text-body text-muted">Points of this machine. Each one records the whole machine at a single moment, and new machines can start from it.</p>
        <div className="shrink-0">
          <Button size="small" does={capture} off={machine.phase === "stopped" && "A stopped machine cannot be captured"}>
            Capture a point
          </Button>
        </div>
      </div>
      <Behind since={points.behind} />
      <DataTable<Point>
        rows={points.state === "ready" ? { state: "ready", value: points.value.points } : points}
        noun={["point", "points"]}
        id={pointId}
        order={order}
        sort={setOrder}
        columns={columns}
        open={(point) => go({ at: "points", open: point.id })}
        actions={(point) => [{ label: "New machine from this point", does: async () => go({ at: "machines", open: { new: { point: point.id } } }) }]}
        each={forEachPoint}
        selected={selected}
        select={setSelected}
        empty={{
          title: "No points of this machine",
          says: "Capture a point to record this machine as it is now. Any number of new machines can start from it.",
          first: { label: "Capture a point", does: capture },
        }}
        again={points.again}
      />
    </div>
  );
}
