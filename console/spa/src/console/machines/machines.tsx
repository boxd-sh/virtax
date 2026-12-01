import { useMemo, useState } from "react";
import type { NodeName, Placed } from "@/api/types/cluster";
import type { Phase } from "@/api/types/machine";
import type { Kind, NetDevice, NetworkId } from "@/api/types/model";
import { Button } from "@/ui/button";
import { ByteCount } from "@/ui/byte-count";
import { CopyText } from "@/ui/copy";
import { nothing, type Narrowing } from "@/ui/filter";
import { Labels } from "@/ui/labels";
import { Chip } from "@/ui/labels-field";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { DataTable, type Column, type Order } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { PhaseMark } from "../marks";
import { go, replace, type Narrowed, type Place } from "../places";
import { called, seen } from "../words";
import { forEachMachine, goMachine, machineActions } from "./actions";
import { NewMachine } from "./new";
import { MachineSheet } from "./sheet";

type AtMachines = Extract<Place, { at: "machines" }>;

const phases: readonly Phase[] = ["running", "paused", "hibernated", "stopped"];
const kinds: readonly Kind[] = ["oci", "efi"];

const idOf = (machine: Placed) => machine.id;

const columns: Column<Placed>[] = [
  { heading: "Name", shows: (machine) => called(machine, machine.id), sorts: (machine) => called(machine, machine.id), waits: "word" },
  { heading: "Phase", shows: (machine) => <PhaseMark machine={machine} />, sorts: (machine) => machine.phase, waits: "mark" },
  { heading: "Kind", shows: (machine) => machine.shape.kind, sorts: (machine) => machine.shape.kind, waits: "word" },
  { heading: "Processors", shows: (machine) => machine.shape.cpus, sorts: (machine) => machine.shape.cpus, waits: "number", align: "end" },
  { heading: "Memory", shows: (machine) => <ByteCount of={machine.shape.memory} />, sorts: (machine) => machine.shape.memory, waits: "number", align: "end" },
  {
    heading: "Address",
    shows: (machine) => {
      const first = machine.shape.devices.find((device): device is NetDevice => device.kind === "net");
      return first?.address ? <CopyText value={first.address} /> : undefined;
    },
    waits: "id",
    mono: true,
  },
  { heading: "Worker", shows: (machine) => machine.on ?? "none, while hibernated", sorts: (machine) => machine.on ?? "", waits: "word", mono: true },
  { heading: "Made", shows: (machine) => <Moment at={new Date(machine.made)} form="ago" />, sorts: (machine) => machine.made, waits: "word" },
  { heading: "Labels", shows: (machine) => <Labels labels={machine.labels} tags={machine.tags} />, waits: "chips" },
];

function oneOf<T extends string>(value: string | undefined, among: readonly T[]): T | undefined {
  return value !== undefined && (among as readonly string[]).includes(value) ? (value as T) : undefined;
}

export function Machines({ place }: { place: AtMachines }) {
  const kept: Narrowed = place.narrowed ?? {};
  const narrowing: Narrowing = { words: kept.words ?? "", labels: kept.labels ?? {}, tags: kept.tags ?? [] };
  const phase = oneOf(kept.more?.phase, phases);
  const kind = oneOf(kept.more?.kind, kinds);
  const on: NodeName | undefined = place.on;
  const network: NetworkId | undefined = kept.more?.network;
  const disk = place.disk;
  const order: Order = kept.sort ? { by: kept.sort, going: kept.going ?? "up" } : { by: "Name", going: "up" };
  const [selected, setSelected] = useState<Placed[]>([]);

  const listed = (next: Partial<AtMachines>) => replace({ ...place, ...next });
  const narrowedTo = (next: Narrowed) => {
    const clean: Narrowed = {};
    if (next.words) clean.words = next.words;
    if (next.labels && Object.keys(next.labels).length > 0) clean.labels = next.labels;
    if (next.tags && next.tags.length > 0) clean.tags = next.tags;
    if (next.sort) {
      clean.sort = next.sort;
      clean.going = next.going;
    }
    const more = Object.fromEntries(Object.entries(next.more ?? {}).filter(([, value]) => value !== ""));
    if (Object.keys(more).length > 0) clean.more = more;
    listed({ narrowed: Object.keys(clean).length > 0 ? clean : undefined });
  };
  const moreTo = (name: "phase" | "kind" | "network", value: string | undefined) => {
    const more: Record<string, string> = { ...(kept.more ?? {}) };
    if (value === undefined) delete more[name];
    else more[name] = value;
    narrowedTo({ ...kept, more });
  };

  const clearAll = () => replace({ ...place, on: undefined, disk: undefined, narrowed: kept.sort ? { sort: kept.sort, going: kept.going } : undefined });

  const labels = narrowing.labels;
  const tags = narrowing.tags;
  const machines = useKept(
    () => api.machine.list({ phase, kind, on, network, disk, labels, tags }),
    about.machine,
    [phase, kind, on, network, disk, JSON.stringify(labels), tags.join("\n")],
  );
  const networks = useKept(() => api.network.list({}), about.network, []);
  const nodes = useKept(() => api.cluster.nodes({}), about.node, []);
  const named = useKept(async () => (disk === undefined ? undefined : api.disk.get({ disk })), about.disk, [disk]);

  const workers: NodeName[] = nodes.state === "ready" ? nodes.value.members.filter((member) => member.kind === "worker").map((member) => member.name) : [];
  const listedMachines: Placed[] = machines.state === "ready" ? machines.value.machines : [];
  const diskName = disk === undefined ? undefined : named.state === "ready" && named.value ? called(named.value, named.value.id) : disk;
  const seenAmong = useMemo(() => seen(listedMachines), [listedMachines]);
  const newMachine = () => go({ at: "machines", open: "new" });

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Machines"
        count={machines.state === "ready" ? listedMachines.length : undefined}
        says="Virtual machines. Each one starts from a boot disk or from a point, and runs on one worker."
        actions={
          <Button emphasis="primary" does={newMachine}>
            New machine
          </Button>
        }
      />
      <Behind since={machines.behind} />
      <DataTable<Placed>
        rows={machines.state === "ready" ? { state: "ready", value: listedMachines } : machines}
        noun={["machine", "machines"]}
        id={idOf}
        columns={columns}
        order={order}
        sort={(next) => narrowedTo({ ...kept, sort: next.by, going: next.going })}
        open={(machine) => goMachine({ open: machine.id, tab: "overview" })}
        actions={machineActions}
        each={forEachMachine}
        selected={selected}
        select={setSelected}
        narrowing={narrowing}
        narrow={(next) => (next === nothing ? clearAll() : narrowedTo({ ...kept, words: next.words, labels: next.labels, tags: next.tags }))}
        seen={seenAmong}
        narrowed={phase !== undefined || kind !== undefined || on !== undefined || network !== undefined || disk !== undefined}
        more={
          <>
            <SelectField<Phase>
              label="Phase"
              bare
              shape="menu"
              none="Any phase"
              options={[
                { value: "running", label: "Running" },
                { value: "paused", label: "Paused" },
                { value: "hibernated", label: "Hibernated" },
                { value: "stopped", label: "Stopped" },
              ]}
              chosen={phase}
              choose={(next) => moreTo("phase", next)}
              triggerClassName="w-[136px]"
            />
            <SelectField<Kind>
              label="Kind"
              bare
              shape="menu"
              none="Any kind"
              options={[
                { value: "oci", label: "oci" },
                { value: "efi", label: "efi" },
              ]}
              chosen={kind}
              choose={(next) => moreTo("kind", next)}
              triggerClassName="w-[144px]"
            />
            <SelectField<NodeName>
              label="Worker"
              bare
              shape="menu"
              none="Any worker"
              options={workers.map((worker) => ({ value: worker, label: worker }))}
              chosen={on}
              choose={(next) => listed({ on: next })}
              triggerClassName="w-[148px]"
            />
            <SelectField<NetworkId>
              label="Network"
              bare
              shape="menu"
              none="Any network"
              options={(networks.state === "ready" ? networks.value.networks : []).map((one) => ({ value: one.id, label: called(one, one.id) }))}
              chosen={network}
              choose={(next) => moreTo("network", next)}
              triggerClassName="w-[148px]"
            />
            {disk !== undefined && (
              <Chip remove={() => listed({ disk: undefined })} removeLabel="Remove">
                {`Disk ${diskName}`}
              </Chip>
            )}
          </>
        }
        empty={{
          title: "No machines yet",
          says: "A machine is a virtual computer. An oci machine runs a command from an OCI image, much like a container. An efi machine boots a complete system of its own from a disk. Either kind can be captured as a point, and new machines can start from it.",
          first: { label: "New machine", does: newMachine },
        }}
        again={machines.again}
      />
      {place.open === "new" || (typeof place.open === "object" && "new" in place.open) ? (
        <NewMachine from={typeof place.open === "object" ? place.open.new : undefined} />
      ) : (
        typeof place.open === "string" && <MachineSheet id={place.open} tab={place.tab ?? "overview"} doing={place.doing} path={place.path} />
      )}
    </div>
  );
}
