import { useLoading } from "@/ui/loading";
import { act } from "@/ui/action";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Problem } from "@/ui/problem";
import { Sheet } from "@/ui/sheet";
import { Skeleton } from "@/ui/skeleton";
import { Tabs, type Tab } from "@/ui/tabs";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { PhaseMark } from "../marks";
import { close, type MachineForm, type MachineTab } from "../places";
import { called } from "../words";
import { doing as goDoing, goMachine, machineActions } from "./actions";
import { Capture } from "./capture";
import { SerialConsole } from "./console";
import { Devices } from "./devices";
import { Egress } from "./egress";
import { Names } from "./names";
import { EnvironmentForm } from "./environment";
import { MachineEvents } from "./events";
import { FileEntry } from "./file-entry";
import { MakeDirectory } from "./file-mkdir";
import { FileRename } from "./file-rename";
import { WriteFile } from "./file-write";
import { Files } from "./files";
import { Inside } from "./inside";
import { Logs } from "./logs";
import { Move } from "./move";
import { Overview } from "./overview";
import { Plug } from "./plug";
import { MachinePoints } from "./points";
import { Reach } from "./reach";
import { Resize } from "./resize";
import { ServicesForm } from "./services";
import { Shell } from "./shell";
import { Stop } from "./stop";

export function MachineSheet({ id, tab, doing, path }: { id: string; tab: MachineTab; doing?: MachineForm; path?: string }) {
  const machine = useKept(() => api.machine.get({ machine: id }), about.machine, [id]);

  const held = useLoading(machine);
  const waits = { phase: held.phase, waiting: <Skeleton shape="box" /> };
  if (held.face === undefined || held.face.state === "waiting" || machine.state === "waiting") {
    return (
      <Sheet title="Machine" id={<Skeleton shape="id" />} mark={<Skeleton shape="mark" />} breadth="wide" close={close} waits={waits}>
        {null}
      </Sheet>
    );
  }
  if (machine.state === "failed") {
    return (
      <Sheet waits={waits} title="Machine" breadth="wide" close={close}>
        <Problem of={machine.failure} />
      </Sheet>
    );
  }

  const it = machine.value;
  const oci = it.shape.kind === "oci";
  const name = called(it, it.id);
  const open = (next: MachineTab) => goMachine({ open: id, tab: next, doing: undefined, path: undefined });
  const back = () => goMachine({ open: id, tab, path, doing: undefined });

  const tabs: Tab<MachineTab>[] = [
    { key: "overview", label: "Overview" },
    { key: "devices", label: "Disks and nets", count: it.shape.devices.length },
    ...(oci ? [{ key: "inside" as const, label: "What it runs" }] : []),
    { key: "points", label: "Points" },
    { key: "reach", label: "From outside" },
    { key: "console", label: "Serial console" },
    ...(oci
      ? [
          { key: "shell" as const, label: "Shell" },
          { key: "logs" as const, label: "Logs" },
          { key: "files" as const, label: "Files" },
        ]
      : []),
    { key: "events", label: "Events" },
  ];

  const main =
    it.phase === "stopped"
      ? { label: "Start", does: () => api.machine.start({ machine: id }), done: `Started ${name}` }
      : it.phase === "paused"
        ? { label: "Resume", does: () => api.machine.resume({ machine: id }), done: `Resumed ${name}` }
        : it.phase === "hibernated"
          ? { label: "Wake", does: () => api.machine.wake({ machine: id }), done: `Woke ${name}` }
          : undefined;
  const settling = it.phase !== it.wanted && `It is changing to ${it.wanted}`;

  return (
    <Sheet
      waits={waits}
      title={name}
      id={<CopyText value={it.id} />}
      mark={<PhaseMark machine={it} />}
      labels={<Labels labels={it.labels} tags={it.tags} fit="all" />}
      breadth="wide"
      close={close}
      actions={
        <div className="flex items-center gap-s">
          {main && (
            <Button emphasis="primary" size="small" does={() => act(main)} off={settling}>
              {main.label}
            </Button>
          )}
          {it.phase !== "stopped" && (
            <Button emphasis="danger" size="small" does={() => goDoing(id, "stop", tab)}>
              Stop
            </Button>
          )}
          <ActionMenu actions={machineActions(it)} />
        </div>
      }
      tabs={<Tabs<MachineTab> tabs={tabs} current={tab} choose={open} />}
    >
      <Behind since={machine.behind} />
      {tab === "overview" && <Overview machine={it} />}
      {tab === "devices" && <Devices machine={it} />}
      {tab === "inside" && oci && <Inside machine={it} />}
      {tab === "points" && <MachinePoints machine={it} />}
      {tab === "reach" && <Reach machine={it} />}
      {tab === "console" && <SerialConsole machine={it} />}
      {tab === "shell" && oci && <Shell machine={it} />}
      {tab === "logs" && oci && <Logs machine={it} />}
      {tab === "files" && oci && <Files machine={it} path={path} />}
      {tab === "events" && <MachineEvents machine={it} />}

      {doing === "stop" && <Stop machine={it} back={back} />}
      {doing === "capture" && <Capture machine={it} back={back} />}
      {doing === "move" && <Move machine={it} back={back} />}
      {doing === "resize" && <Resize machine={it} back={back} />}
      {doing === "plug" && <Plug machine={it} back={back} />}
      {typeof doing === "object" && "egress" in doing && <Egress machine={it} net={doing.egress} back={back} />}
      {typeof doing === "object" && "names" in doing && <Names machine={it} net={doing.names} back={back} />}
      {typeof doing === "object" && "entry" in doing && oci && <FileEntry machine={it} path={doing.entry} back={back} />}
      {typeof doing === "object" && "rename" in doing && oci && <FileRename machine={it} path={doing.rename} back={back} />}
      {doing === "mkdir" && oci && <MakeDirectory machine={it} where={path} back={back} />}
      {doing === "write" && oci && <WriteFile machine={it} where={path} back={back} />}
      {doing === "environment" && oci && <EnvironmentForm machine={it} back={back} />}
      {doing === "services" && oci && <ServicesForm machine={it} back={back} />}
      {doing === "describe" && <Describe thing={it} title={`Name, labels and tags of ${name}`} update={(as) => api.machine.update({ machine: id, ...as })} close={back} />}
    </Sheet>
  );
}
