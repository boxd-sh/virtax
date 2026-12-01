import type { Member, NodeName, Placed } from "@/api/types/cluster";
import type { Event } from "@/api/types/control";
import type { MachineId } from "@/api/types/machine";
import type { Failure } from "@/kit/failure";
import { Feed } from "@/ui/feed";
import type { Loading } from "@/ui/loading";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { useCallback, useEffect, useState } from "react";
import { api } from "../console";
import { useKept } from "../current";
import { about as listens } from "../about";
import { replace, type Place } from "../places";
import { called } from "../words";
import { EventWords, stress } from "./event";

export { EventWords, stress };

export type About = "machines" | "disks" | "points" | "networks" | "outside" | "secrets" | "nodes" | "leader";

const changedAbout: Record<Extract<Event, { what: "changed" }>["of"], About> = {
  machine: "machines",
  disk: "disks",
  point: "points",
  network: "networks",
  port: "outside",
  gateway: "outside",
  host: "outside",
  zone: "outside",
  certificate: "outside",
  store: "secrets",
  node: "nodes",
};

export function about(event: Event): About {
  if (event.what === "changed") return changedAbout[event.of];
  if (event.what === "leader-elected") return "leader";
  if (event.what.startsWith("machine")) return "machines";
  if (event.what.startsWith("disk")) return "disks";
  if (event.what.startsWith("point")) return "points";
  if (event.what.startsWith("network")) return "networks";
  return "nodes";
}

const waitingAtMost = 800;
const kept = 5000;

export function useEvents(of: { machine?: MachineId; node?: NodeName }): Loading<Event[]> & { again: () => void } {
  const [loading, setLoading] = useState<Loading<Event[]>>({ state: "waiting" });
  const [round, setRound] = useState(0);
  const again = useCallback(() => setRound((now) => now + 1), []);

  useEffect(() => {
    let stopped = false;
    let came: Event[] = [];
    let connection: { close: () => void } | undefined;
    let retry: number | undefined;
    setLoading({ state: "waiting" });
    const opened = window.setTimeout(() => {
      if (!stopped) setLoading((now) => (now.state === "waiting" ? { state: "ready", value: came } : now));
    }, waitingAtMost);
    const open = () => {
      const last = came[came.length - 1];
      connection = api.cluster.events({ ...of, follow: true, ...(last ? { after: last.at } : {}) }).open({
        item: (event) => {
          if (stopped) return;
          came = came.length >= kept ? [...came.slice(came.length - kept + 1), event] : [...came, event];
          setLoading({ state: "ready", value: came });
        },
        end: (ending) => {
          if (stopped) return;
          if (ending.failure && came.length === 0) {
            setLoading({ state: "failed", failure: ending.failure as Failure });
            return;
          }
          retry = window.setTimeout(open, 2000);
        },
      });
    };
    open();
    return () => {
      stopped = true;
      window.clearTimeout(opened);
      window.clearTimeout(retry);
      connection?.close();
    };
  }, [of.machine, of.node, round]);

  return { ...loading, again } as Loading<Event[]> & { again: () => void };
}

const kinds: readonly About[] = ["machines", "disks", "points", "networks", "outside", "secrets", "nodes", "leader"];

type Here = Extract<Place, { at: "events" }>;

export function Events({ place }: { place: Here }) {
  const chosen = place.narrowed?.more?.about;
  const kind: About | undefined = (kinds as readonly string[]).includes(chosen ?? "") ? (chosen as About) : undefined;
  const machine: MachineId | undefined = place.machine;
  const node: NodeName | undefined = place.node;
  const [following, setFollowing] = useState(true);
  const followed = useEvents({ machine, node });
  const events: Loading<Event[]> = followed.state === "ready" && kind !== undefined ? { ...followed, value: followed.value.filter((event) => about(event) === kind) } : followed;
  const listed = useKept(() => api.machine.list({}), listens.machine, []);
  const machines: Placed[] = listed.state === "ready" ? listed.value.machines : [];
  const nodes = useKept(() => api.cluster.nodes({}), listens.node, []);
  const members: Member[] = nodes.state === "ready" ? nodes.value.members : [];

  const narrowed = (about: About | undefined) => {
    const more = { ...(place.narrowed?.more ?? {}) };
    if (about === undefined) delete more.about;
    else more.about = about;
    return { ...place.narrowed, more: Object.keys(more).length > 0 ? more : undefined };
  };

  return (
    <div className="flex h-full flex-col">
      <PageHeading
        title="Events"
        says="Everything that happens in the cluster, as it happens: machines made, started, stopped and moved; disks and points becoming ready; nodes joining, leaving, dying and coming back; and leaders being elected."
      />
      <div className="mb-l flex flex-wrap items-end gap-m">
        <SelectField<About>
          className="w-[176px]"
          label="About"
          shape="menu"
          none="Everything"
          options={[
            { value: "machines", label: "Machines" },
            { value: "disks", label: "Disks" },
            { value: "points", label: "Points" },
            { value: "networks", label: "Networks" },
            { value: "outside", label: "From outside" },
            { value: "secrets", label: "Secrets" },
            { value: "nodes", label: "Nodes" },
            { value: "leader", label: "Leaders" },
          ]}
          chosen={kind}
          choose={(next) => replace({ ...place, narrowed: narrowed(next) })}
        />
        <SelectField<MachineId>
          className="w-[224px]"
          label="Machine"
          shape="menu"
          none="Any machine"
          options={machines.map((one) => ({ value: one.id, label: called(one, one.id) }))}
          chosen={machine}
          choose={(next) => replace({ ...place, machine: next, node: undefined })}
        />
        <SelectField<NodeName>
          className="w-[224px]"
          label="Node"
          shape="menu"
          none="Any node"
          options={members.map((one) => ({ value: one.name, label: one.name }))}
          chosen={node}
          choose={(next) => replace({ ...place, node: next, machine: undefined })}
        />
      </div>
      <div className="h-[calc(100dvh-280px)] min-h-[320px]">
        <Feed<Event>
          entries={events}
          at={(event) => new Date(event.time)}
          shows={(event) => <EventWords event={event} />}
          stress={stress}
          following={following}
          follow={setFollowing}
          noun="events"
          empty={{
            title: "Nothing has happened yet",
            says: "Events appear here as they happen, such as a machine starting or stopping, a disk becoming ready, or a node found dead. Keep this page open to watch the cluster.",
          }}
          again={followed.again}
        />
      </div>
    </div>
  );
}
