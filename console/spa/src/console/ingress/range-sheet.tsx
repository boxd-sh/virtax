import { useMemo, useState } from "react";
import type { NodeName } from "@/api/types/cluster";
import type { OutsideAddress, Range, RangeName } from "@/api/types/ingress";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { StatusMark } from "@/ui/status";
import { DataTable, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { close, go } from "../places";
import { uses } from "./ranges";

type Holding = { address: OutsideAddress; by?: NodeName };

const most = 4096;

function addressesOf(block: string): OutsideAddress[] {
  const [base, bits] = block.split("/");
  const parts = base.split(".").map(Number);
  if (parts.length !== 4 || parts.some((part) => !Number.isInteger(part) || part < 0 || part > 255)) return [base];
  const length = bits === undefined ? 32 : Number(bits);
  if (!Number.isInteger(length) || length < 0 || length > 32) return [base];
  const size = 2 ** (32 - length);
  const whole = parts.reduce((sum, part) => sum * 256 + part, 0);
  const start = whole - (whole % size);
  return Array.from({ length: Math.min(size, most) }, (_, at) => {
    const value = start + at;
    return [Math.floor(value / 2 ** 24) % 256, Math.floor(value / 2 ** 16) % 256, Math.floor(value / 2 ** 8) % 256, value % 256].join(".");
  });
}

function holdingsOf(range: Range): Holding[] {
  const by = new Map(range.held.map((held) => [held.address, held.by]));
  const every = new Set(range.blocks.flatMap(addressesOf));
  for (const held of range.held) every.add(held.address);
  return [...every].map((address) => ({ address, by: by.get(address) }));
}

export function RangeSheet({ name }: { name: RangeName }) {
  const range = useKept(() => api.range.get({ range: name }), [], [name]);
  const [order, setOrder] = useState<Order>({ by: "Address", going: "up" });
  const it: Range | undefined = range.state === "ready" ? range.value : undefined;
  const holdings = useMemo(() => (it ? holdingsOf(it) : undefined), [it]);

  if (range.state === "failed") {
    return (
      <Sheet title={name} close={close}>
        <Callout tone="problem" title="This range could not be loaded">
          <Problem of={range.failure} />
        </Callout>
      </Sheet>
    );
  }

  return (
    <Sheet title={name} mark={<StatusMark tone="resting" label="from the configuration" />} close={close}>
      <Behind since={range.behind} />
      <div className="flex flex-col gap-xl">
        <Section title="The range" says="Set in the cluster's configuration; it cannot be changed here.">
          <Details
            of={it}
            fields={{
              "Used for": (one) => uses[one.use === "ports" ? "ports" : "hosts"],
              Blocks: (one) => (
                <div className="flex flex-col gap-xs">
                  {one.blocks.map((block) => (
                    <CopyText key={block} value={block} />
                  ))}
                </div>
              ),
              "Its public ports": (one) =>
                one.use === "ports" ? (
                  <Button emphasis="quiet" size="small" does={() => go({ at: "ports", range: one.name })}>
                    Show the public ports of this range
                  </Button>
                ) : (
                  "None: its addresses are for hosts"
                ),
            }}
          />
        </Section>
        <Section title="Who holds each address" says="An ingress node accepts traffic for the addresses its configuration names. An address that no node holds receives nothing.">
          <DataTable<Holding>
            rows={holdings ? { state: "ready", value: holdings } : { state: "waiting" }}
            noun={["address", "addresses"]}
            id={(holding) => holding.address}
            columns={[
              { heading: "Address", shows: (holding) => <CopyText value={holding.address} />, sorts: (holding) => holding.address, waits: "id", mono: true },
              {
                heading: "Held by",
                shows: (holding) =>
                  holding.by ? (
                    <Button emphasis="quiet" size="small" does={() => go({ at: "nodes", open: holding.by })}>
                      {holding.by}
                    </Button>
                  ) : (
                    <StatusMark tone="warning" label="no node" />
                  ),
                sorts: (holding) => holding.by ?? "",
                waits: "word",
              },
            ]}
            order={order}
            sort={setOrder}
            empty={{ title: "No addresses", says: "This range's blocks contain no addresses." }}
            again={range.again}
          />
        </Section>
      </div>
    </Sheet>
  );
}
