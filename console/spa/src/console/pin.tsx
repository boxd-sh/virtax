import { useEffect, useState } from "react";
import type { NodeName } from "@/api/types/cluster";
import type { Architecture } from "@/api/types/machine";
import type { Pinned } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { tell } from "@/ui/notice";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { SwitchField } from "@/ui/switch-field";
import { about } from "./about";
import { api } from "./console";
import { useKept } from "./current";

export function PinToWorkers({ name, pinned, architecture, pin }: { name: string; pinned?: Pinned; architecture?: Architecture; pin: (on: NodeName[]) => Promise<unknown> }) {
  const nodes = useKept(() => api.cluster.nodes({}), about.node, []);
  const workers: NodeName[] =
    nodes.state === "ready"
      ? nodes.value.members
          .filter((member) => member.kind === "worker" && (architecture === undefined || (member.has?.architecture ?? "x86-64") === architecture))
          .map((member) => member.name)
          .sort()
      : [];
  const to = (pinned?.to ?? []).join("\n");
  const [chosen, setChosen] = useState<NodeName[]>(pinned?.to ?? []);
  useEffect(() => setChosen(to === "" ? [] : to.split("\n")), [to]);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Section title="Pin to chosen workers" says="A machine made from it goes on a worker that has it, when one can take the machine.">
      <div className="flex flex-col gap-s">
        {workers.map((worker) => (
          <SwitchField key={worker} label={worker} on={chosen.includes(worker)} set={(on) => setChosen((now) => (on ? [...now.filter((one) => one !== worker), worker] : now.filter((one) => one !== worker)))} />
        ))}
        <div>
          <Button
            size="small"
            off={chosen.length === 0 ? "Switch on at least one worker" : undefined}
            does={async () => {
              const answer = await pin(chosen);
              if (failed(answer)) {
                setFailure(answer);
                return;
              }
              setFailure(undefined);
              tell({ tone: "done", says: `Pinned ${name} to ${chosen.length} ${chosen.length === 1 ? "worker" : "workers"}` });
            }}
          >
            Pin to these workers
          </Button>
        </div>
        {failure && <Problem of={failure} />}
      </div>
    </Section>
  );
}
