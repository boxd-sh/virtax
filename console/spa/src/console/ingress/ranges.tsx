import type { Range } from "@/api/types/ingress";
import { PageHeading } from "@/ui/page-heading";
import { DataTable } from "@/ui/table";
import { Behind } from "../current";
import { go, replace, type Place } from "../places";
import { orderOf, sortedBy, useRanges } from "./ports";
import { RangeSheet } from "./range-sheet";

export const uses: Record<"ports" | "hosts", string> = {
  ports: "Public ports: its addresses are given out one port at a time",
  hosts: "Hosts: its addresses carry every host, on ports 80 and 443",
};

export function Ranges({ place }: { place: Extract<Place, { at: "ranges" }> }) {
  const order = orderOf(place.narrowed, "Name");
  const ranges = useRanges();

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Ranges"
        count={ranges.state === "ready" ? ranges.value.ranges.length : undefined}
        says="The outside addresses the cluster uses, as set in its configuration. They are read-only here; whoever runs the cluster changes them in the configuration."
      />
      <Behind since={ranges.behind} />
      <DataTable<Range>
        rows={ranges.state === "ready" ? { ...ranges, value: ranges.value.ranges } : ranges}
        noun={["range", "ranges"]}
        id={(range) => range.name}
        columns={[
          { heading: "Name", shows: (range) => range.name, sorts: (range) => range.name, waits: "word", mono: true },
          { heading: "Used for", shows: (range) => uses[range.use === "ports" ? "ports" : "hosts"], sorts: (range) => range.use, waits: "line" },
          { heading: "Addresses", shows: (range) => range.blocks.join(", "), waits: "id", mono: true },
          { heading: "Ports given out", shows: (range) => range.only?.map((span) => `${span.from}-${span.to}`).join(", "), waits: "id", mono: true },
          { heading: "Held by a node", shows: (range) => range.held.length, sorts: (range) => range.held.length, waits: "number", align: "end" },
        ]}
        order={order}
        sort={(next) => replace({ ...place, narrowed: sortedBy(place.narrowed, next) })}
        open={(range) => go({ ...place, open: range.name })}
        empty={{
          title: "No ranges",
          says: "A range is a set of outside addresses, used for public ports or for hosts. Ranges are set in the cluster's configuration, which currently names none, so nothing outside can reach a machine yet. Whoever runs the cluster can add ranges there.",
        }}
        again={ranges.again}
      />
      {place.open && <RangeSheet key={place.open} name={place.open} />}
    </div>
  );
}
