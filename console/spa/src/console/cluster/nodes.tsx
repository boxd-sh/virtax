import type { Control, Member, NodeName } from "@/api/types/cluster";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import type { Loading } from "@/ui/loading";
import { PageHeading } from "@/ui/page-heading";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { StatusMark } from "@/ui/status";
import { DataTable, type Order } from "@/ui/table";
import { TextField } from "@/ui/text-field";
import { useState } from "react";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { HealthMark, MembershipMark, PlacementMark } from "../marks";
import { go, replace, type Narrowed, type Place } from "../places";
import { JoinNode } from "./join";
import { forEachNode, nodeActions } from "./node-actions";
import { NodeSheet } from "./node-sheet";

type Here = Extract<Place, { at: "nodes" }>;

function oneOf<T extends string>(value: string | undefined, values: readonly T[]): T | undefined {
  return (values as readonly string[]).includes(value ?? "") ? (value as T) : undefined;
}

function narrowedWith(place: Here, change: Omit<Narrowed, "more">, only: Record<string, string | undefined> = {}): void {
  const now = place.narrowed ?? {};
  const more: Record<string, string> = {};
  for (const [key, value] of Object.entries({ ...(now.more ?? {}), ...only })) if (value !== undefined && value !== "") more[key] = value;
  const next: Narrowed = { ...now, ...change, more: Object.keys(more).length > 0 ? more : undefined };
  if (!next.words) delete next.words;
  replace({ at: "nodes", narrowed: next });
}

export function Nodes({ place }: { place: Here }) {
  const nodes = useKept(() => api.cluster.nodes({}), about.node, []);
  const leader: Control | undefined = nodes.state === "ready" ? nodes.value.controls.find((control) => control.name === nodes.value.leader) : undefined;
  const more = place.narrowed?.more ?? {};
  const kind = oneOf<Member["kind"]>(more.kind, ["worker", "ingress"]);
  const health = oneOf<"alive" | "dead">(more.health, ["alive", "dead"]);
  const membership = oneOf<Member["membership"]>(more.membership, ["serving", "draining", "drained"]);
  const words = place.narrowed?.words ?? "";
  const order: Order = place.narrowed?.sort ? { by: place.narrowed.sort, going: place.narrowed.going ?? "up" } : { by: "Name", going: "up" };
  const [controlOrder, setControlOrder] = useState<Order>({ by: "Name", going: "up" });
  const [selected, setSelected] = useState<Member[]>([]);
  const lower = words.trim().toLowerCase();
  const members: Loading<Member[]> =
    nodes.state === "ready"
      ? {
          ...nodes,
          value: nodes.value.members.filter(
            (member) =>
              (kind === undefined || member.kind === kind) &&
              (health === undefined || member.health === health) &&
              (membership === undefined || member.membership === membership) &&
              (lower === "" || member.name.toLowerCase().includes(lower) || member.at.toLowerCase().includes(lower)),
          ),
        }
      : nodes;

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Nodes"
        says="The computers that make up the cluster. Control nodes vote and keep the cluster's state, workers run the machines, and ingress nodes receive traffic from outside."
        actions={
          <Button emphasis="primary" does={() => go({ at: "nodes", open: "new", narrowed: place.narrowed })}>
            Add a node
          </Button>
        }
      />
      <Behind since={nodes.behind} />
      <div className="flex flex-col gap-xl">
        <Section title="Control nodes" says="Named in the cluster's configuration; this list does not change while the cluster runs. One of them is the leader and orders every change.">
          <div className="flex flex-col gap-m">
            <DataTable<Control>
              rows={nodes.state === "ready" ? { ...nodes, value: nodes.value.controls } : nodes}
              noun={["control node", "control nodes"]}
              id={(control) => control.name}
              columns={[
                { heading: "Name", shows: (control) => control.name, sorts: (control) => control.name, waits: "word", mono: true },
                { heading: "Address", shows: (control) => <CopyText value={control.at} />, waits: "id", mono: true },
                { heading: "Role", shows: (control) => (leader?.name === control.name ? <StatusMark tone="good" label="leader" /> : <StatusMark tone="resting" label="voter" />), waits: "mark" },
              ]}
              order={controlOrder}
              sort={setControlOrder}
              empty={{ title: "No control nodes", says: "Every cluster has control nodes, named in its configuration. If none are shown, this node cannot read the cluster's state yet." }}
              again={nodes.again}
            />
            {nodes.state === "ready" && !leader && (
              <div>
                <StatusMark tone="bad" label="No leader right now: the control nodes are electing one, and nothing can be changed until they have" />
              </div>
            )}
          </div>
        </Section>
        <Section title="Workers and ingress nodes">
          <div className="flex flex-col gap-l">
            <div className="flex flex-wrap items-end gap-m">
              <TextField
                className="w-[280px]"
                label="Find nodes by name or address"
                holds={words}
                set={(typed) => narrowedWith(place, { words: typed })}
                example="Find nodes"
              />
              <SelectField<Member["kind"]>
                className="w-[176px]"
                label="Kind"
                shape="menu"
                none="Any kind"
                options={[
                  { value: "worker", label: "Workers" },
                  { value: "ingress", label: "Ingress nodes" },
                ]}
                chosen={kind}
                choose={(next) => narrowedWith(place, {}, { kind: next })}
              />
              <SelectField<"alive" | "dead">
                className="w-[176px]"
                label="Health"
                shape="menu"
                none="Any health"
                options={[
                  { value: "alive", label: "Alive" },
                  { value: "dead", label: "Dead" },
                ]}
                chosen={health}
                choose={(next) => narrowedWith(place, {}, { health: next })}
              />
              <SelectField<Member["membership"]>
                className="w-[176px]"
                label="Membership"
                shape="menu"
                none="Any membership"
                options={[
                  { value: "serving", label: "Serving" },
                  { value: "draining", label: "Draining" },
                  { value: "drained", label: "Drained" },
                ]}
                chosen={membership}
                choose={(next) => narrowedWith(place, {}, { membership: next })}
              />
            </div>
            <DataTable<Member>
              rows={members}
              noun={["node", "nodes"]}
              id={(member) => member.name}
              columns={[
                { heading: "Name", shows: (member) => member.name, sorts: (member) => member.name, waits: "word", mono: true },
                { heading: "Kind", shows: (member) => member.kind, sorts: (member) => member.kind, waits: "word" },
                { heading: "Health", shows: (member) => <HealthMark health={member.health} />, sorts: (member) => member.health, waits: "mark" },
                { heading: "Membership", shows: (member) => <MembershipMark member={member} />, sorts: (member) => member.membership, waits: "mark" },
                { heading: "Placement", shows: (member) => (member.kind === "worker" ? <PlacementMark placement={member.placement} /> : undefined), waits: "mark" },
                { heading: "Address", shows: (member) => <CopyText value={member.at} />, sorts: (member) => member.at, waits: "id", mono: true },
              ]}
              order={order}
              sort={(next) => narrowedWith(place, { sort: next.by, going: next.going })}
              open={(member) => go({ at: "nodes", open: member.name, narrowed: place.narrowed })}
              actions={nodeActions}
              each={forEachNode}
              selected={selected}
              select={setSelected}
              narrowed={words !== "" || kind !== undefined || health !== undefined || membership !== undefined}
              empty={{
                title: "No workers or ingress nodes yet",
                says: "A worker runs machines, and an ingress node lets traffic from outside reach them. Once a node is set up with the cluster's configuration, add it here with its name and the address at which the control nodes can reach it.",
                first: { label: "Add a node", does: () => go({ at: "nodes", open: "new", narrowed: place.narrowed }) },
              }}
              again={nodes.again}
            />
          </div>
        </Section>
      </div>
      {place.open === "new" ? <JoinNode /> : place.open && <NodeSheet key={place.open} name={place.open as NodeName} />}
    </div>
  );
}
