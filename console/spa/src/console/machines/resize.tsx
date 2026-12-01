import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Bytes } from "@/api/types/machine";
import { failed, type Failure } from "@/kit/failure";
import { bytes } from "@/ui/byte-count";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { NumberField } from "@/ui/number-field";
import { Sheet } from "@/ui/sheet";
import { SizeField } from "@/ui/size-field";
import { api } from "../console";
import { called } from "../words";

export function Resize({ machine, back }: { machine: Placed; back: () => void }) {
  const name = called(machine, machine.id);
  const most = machine.shape.most ?? { cpus: machine.shape.cpus, memory: machine.shape.memory };
  const [cpus, setCpus] = useState<number | undefined>(machine.shape.cpus);
  const [memory, setMemory] = useState<Bytes | undefined>(machine.shape.memory);
  const [failure, setFailure] = useState<Failure | undefined>();
  return (
    <Sheet title={`Resize ${name}`} breadth="narrow" close={back}>
      <Form
        submit="Resize machine"
        does={async () => {
          const answer = await api.machine.resize({ machine: machine.id, cpus, memory });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Resized ${name}` });
          back();
        }}
        cancel={back}
        failure={failure}
        ready={cpus === undefined && memory === undefined ? "Change the processors or the memory first" : true}
      >
        <p className="text-body text-text">The machine keeps running and gets the new size immediately, whether larger or smaller. It can never exceed the maximum it was made with.</p>
        <NumberField label="Processors" unit="processors" holds={cpus} set={setCpus} least={1} most={most.cpus} hint={`At most ${most.cpus}.`} />
        <SizeField label="Memory" holds={memory} set={setMemory} hint={`At most ${bytes(most.memory)}.`} />
      </Form>
    </Sheet>
  );
}
