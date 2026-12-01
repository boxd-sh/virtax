import { useEffect, useState } from "react";
import type { NodeName } from "@/api/types/cluster";
import type { DiskId, PointId } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { NumberField } from "@/ui/number-field";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { SizeField } from "@/ui/size-field";
import { StatusMark } from "@/ui/status";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go } from "../places";
import { shortened } from "../words";
import { blankFrom, linedUpFor, make, useFreeDisks, useWorkers, type Draft, type Step } from "./draft";
import { EnvironmentFields } from "./environment-fields";
import { DeviceFields } from "./new-devices";
import { RunFields } from "./new-run";
import { StartFrom } from "./new-start";
import { ServicesField } from "./services-field";

export function NewMachine({ from }: { from?: { point: PointId } | { disk: DiskId } }) {
  const [start, setStart] = useState<Draft>(() => blankFrom(from));
  const [draft, set] = useState<Draft>(start);
  const [steps, setSteps] = useState<Step[]>([]);
  const [failure, setFailure] = useState<Failure | undefined>();
  const disks = useFreeDisks();
  const workers = useWorkers();
  const boot = draft.boot;
  const image = boot.by === "disk" ? disks.find((disk) => disk.id === boot.disk)?.says : undefined;
  const fromPoint = from && "point" in from ? from.point : undefined;

  useEffect(() => {
    if (fromPoint === undefined) return;
    let here = true;
    void api.point.get({ point: fromPoint }).then((point) => {
      if (!here || failed(point)) return;
      const linedUp = linedUpFor(point);
      setStart((now) => ({ ...now, linedUp }));
      set((now) => (now.point === fromPoint && now.linedUp.length === 0 ? { ...now, linedUp } : now));
    });
    return () => {
      here = false;
    };
  }, [fromPoint]);

  const sized = draft.origin !== "point";
  const ready: true | string =
    draft.origin === "point" && draft.point === undefined
      ? "Choose a point"
      : draft.boot.by === "image" && draft.boot.image === ""
        ? "Name an image"
        : draft.boot.by === "url" && draft.boot.url === ""
          ? "Give the address of a disk image"
          : draft.boot.by === "disk" && draft.boot.disk === undefined
            ? "Choose a boot disk"
            : sized && (draft.cpus === undefined || draft.memory === undefined)
              ? "Set the processors and memory"
              : true;

  return (
    <Sheet title="New machine" breadth="wide" close={close} unsaved={JSON.stringify(draft) !== JSON.stringify(start)}>
      <Form
        submit="Create machine"
        does={async () => {
          setFailure(undefined);
          const made = await make(draft, setSteps);
          if (failed(made)) {
            setFailure(made);
            return;
          }
          tell({ tone: "done", says: `Created ${draft.described.name || shortened(made.machine)}` });
          go({ at: "machines", open: made.machine });
        }}
        cancel={close}
        failure={failure}
        ready={ready}
      >
        <StartFrom draft={draft} set={set} />
        {sized && (
          <Section title="Size" says="It can be resized while it runs, up to the maximum it is made with.">
            <div className="grid grid-cols-2 items-start gap-x-m gap-y-l">
              <NumberField label="Processors" unit="processors" holds={draft.cpus} set={(cpus) => set({ ...draft, cpus })} least={1} />
              <SizeField label="Memory" holds={draft.memory} set={(memory) => set({ ...draft, memory })} />
              <NumberField
                label="At most processors"
                unit="processors"
                holds={draft.most?.cpus}
                set={(cpus) => set({ ...draft, most: { ...draft.most, cpus } })}
                least={1}
                hint="The most it can be grown to while it runs. Defaults to what it starts with."
                optional
              />
              <SizeField label="At most memory" holds={draft.most?.memory} set={(memory) => set({ ...draft, most: { ...draft.most, memory } })} optional />
            </div>
          </Section>
        )}
        {draft.origin === "oci" && <RunFields run={draft.run} set={(run) => set({ ...draft, run })} image={image} />}
        {draft.origin === "oci" && (
          <Section title="Variables and secrets">
            <EnvironmentFields holds={draft.environment} set={(environment) => set({ ...draft, environment })} />
          </Section>
        )}
        {draft.origin === "oci" && (
          <Section title="Guest services" says="Programs from the cluster's configuration that run inside the machine alongside its command.">
            <ServicesField holds={draft.services} set={(services) => set({ ...draft, services })} />
          </Section>
        )}
        <DeviceFields draft={draft} set={set} />
        <Section title="Where">
          <SelectField<NodeName>
            label="Worker"
            shape="menu"
            none="The worker the cluster picks"
            options={workers.map((worker) => ({ value: worker, label: worker }))}
            chosen={draft.on}
            choose={(on) => set({ ...draft, on })}
          />
        </Section>
        <Describing described={draft.described} set={(described) => set({ ...draft, described })} />
        {steps.length > 0 && (
          <ul className="grid grid-cols-[max-content_1fr] items-center gap-s">
            {steps.map((step) => (
              <li key={step.says} className="col-span-2 grid grid-cols-subgrid items-center">
                <StatusMark tone={step.state === "done" ? "good" : step.state === "failed" ? "bad" : step.state === "doing" ? "busy" : "resting"} label={step.state === "waiting" ? "to do" : step.state} />
                <span className="text-body text-text">{step.says}</span>
              </li>
            ))}
          </ul>
        )}
      </Form>
    </Sheet>
  );
}
