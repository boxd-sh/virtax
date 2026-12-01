import { useMemo, useState } from "react";
import { fail } from "@/kit/failure";
import { Button } from "@/ui/button";
import { nothing, type Narrowing } from "@/ui/filter";
import type { Loading } from "@/ui/loading";
import { SelectField } from "@/ui/select-field";
import { DataTable, type Column, type Order } from "@/ui/table";

export const title = "DataTable";

type Machine = { id: string; name: string; phase: "running" | "stopped" | "paused"; worker: string; memory: number; labels: Record<string, string>; tags: string[]; made: Date };

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
const phases = ["running", "stopped", "paused"] as const;
const teams = ["storage", "web", "data"];

const made: Machine[] = Array.from({ length: 24 }, (_, at) => ({
  id: `m-${(0x3f2a1 + at * 7919).toString(16)}`,
  name: `${["web", "db", "cache", "worker"][at % 4]}-${Math.floor(at / 4) + 1}`,
  phase: phases[at % 3] as Machine["phase"],
  worker: `worker-${(at % 5) + 1}`,
  memory: (1 + (at % 4)) * 1024,
  labels: { team: teams[at % 3] as string },
  tags: at % 2 === 0 ? ["edge"] : ["ipv6"],
  made: new Date(Date.now() - at * 3600_000),
}));

const columns: Column<Machine>[] = [
  { heading: "Name", shows: (row) => row.name, waits: "word", sorts: (row) => row.name },
  { heading: "Id", shows: (row) => row.id, waits: "id", mono: true, sorts: (row) => row.id },
  { heading: "Phase", shows: (row) => row.phase, waits: "mark", sorts: (row) => row.phase },
  { heading: "Worker", shows: (row) => row.worker, waits: "word" },
  { heading: "Memory", shows: (row) => `${row.memory} MiB`, waits: "number", align: "end", sorts: (row) => row.memory },
  { heading: "Made", shows: (row) => row.made.toISOString().slice(0, 16).replace("T", " "), waits: "word", sorts: (row) => row.made },
];

type Face = "rows" | "waiting" | "failed" | "empty";

export default function TablePart() {
  const [face, setFace] = useState<Face>("rows");
  const [machines, setMachines] = useState(made);
  const [order, setOrder] = useState<Order>({ by: "Name", going: "up" });
  const [selected, setSelected] = useState<Machine[]>([]);
  const [narrowing, setNarrowing] = useState<Narrowing>(nothing);
  const [phase, setPhase] = useState<Machine["phase"] | undefined>();
  const [opened, setOpened] = useState<string | undefined>();

  const narrowed = useMemo(
    () =>
      machines.filter(
        (row) =>
          (phase === undefined || row.phase === phase) &&
          Object.entries(narrowing.labels).every(([key, value]) => row.labels[key] === value) &&
          narrowing.tags.every((tag) => row.tags.includes(tag)),
      ),
    [machines, narrowing, phase],
  );

  const rows: Loading<Machine[]> =
    face === "waiting"
      ? { state: "waiting" }
      : face === "failed"
        ? { state: "failed", failure: fail("unavailable", "The control API does not answer", { leader: "node-2" }) }
        : { state: "ready", value: face === "empty" ? [] : narrowed };

  return (
    <div className="flex flex-col gap-l">
      <div className="flex flex-wrap items-center gap-s">
        {(["rows", "waiting", "failed", "empty"] as Face[]).map((one) => (
          <Button key={one} emphasis={one === face ? "primary" : "plain"} size="small" does={() => setFace(one)}>
            {one}
          </Button>
        ))}
        <Button size="small" does={() => setMachines((now) => [{ ...made[0]!, id: `m-${Math.random().toString(16).slice(2, 7)}`, name: `new-${now.length}`, made: new Date() }, ...now])}>
          add a row
        </Button>
        <span className="ml-auto font-mono text-small text-faint">{opened ? `opened ${opened}` : "press a row to open it; j k Enter x; ⌘A"}</span>
      </div>
      <DataTable<Machine>
        rows={rows}
        columns={columns}
        id={(row) => row.id}
        noun={["machine", "machines"]}
        order={order}
        sort={setOrder}
        open={(row) => setOpened(row.name)}
        actions={(row) => [
          { label: "Open", does: async () => setOpened(row.name) },
          { label: "Pause", does: () => wait(600), done: `Paused ${row.name}`, off: row.phase === "running" ? undefined : "Only a running machine can be paused" },
          "line",
          { label: "Remove", emphasis: "danger", does: () => wait(600).then(() => setMachines((now) => now.filter((other) => other.id !== row.id))), done: `Removed ${row.name}`, asks: { title: `Remove ${row.name}?`, says: "It stops at once.", confirm: "Remove machine" } },
        ]}
        each={[
          { label: "Start", each: () => wait(500 + Math.random() * 1500), takes: (row) => row.phase !== "running", done: (count) => `Started ${count} machines` },
          { label: "Stop", each: (row) => wait(400 + Math.random() * 900).then(() => (row.name.startsWith("db") ? fail("conflict", `${row.name} is busy`, { machine: row.name }) : undefined)), done: (count) => `Stopped ${count} machines` },
          {
            label: "Remove",
            emphasis: "danger",
            each: (row) => wait(500).then(() => setMachines((now) => now.filter((other) => other.id !== row.id))),
            asks: (count) => ({ title: `Remove ${count} machines?`, says: "They stop at once.", confirm: `Remove ${count} machines` }),
            done: (count) => `Removed ${count} machines`,
          },
        ]}
        selected={selected}
        select={setSelected}
        narrowing={narrowing}
        narrow={(next) => {
          setNarrowing(next);
          if (next === nothing) setPhase(undefined);
        }}
        seen={{ labels: { team: teams }, tags: ["edge", "ipv6"] }}
        more={
          <div className="w-[160px]">
            <SelectField<Machine["phase"]>
              label="Phase"
              shape="menu"
              bare
              none="Any phase"
              options={phases.map((one) => ({ value: one, label: one }))}
              chosen={phase}
              choose={setPhase}
            />
          </div>
        }
        narrowed={phase !== undefined}
        empty={{ title: "No machines yet", says: "A machine is a computer of its own on one of the cluster's workers, with its disks and its place on networks.", first: { label: "Create machine", does: () => wait(400) } }}
        again={() => setFace("rows")}
      />
    </div>
  );
}
