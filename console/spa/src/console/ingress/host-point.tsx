import { useState } from "react";
import type { Host, HostTarget } from "@/api/types/names";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { MachinePortField, type Aim } from "./target-field";

export function targetOf(aim: Aim): HostTarget | undefined {
  return aim.machine !== undefined && aim.port !== undefined ? { machine: aim.machine, port: aim.port } : undefined;
}

export function HostPoint({ host, done }: { host: Host; done: () => void }) {
  const [aim, setAim] = useState<Aim>({ machine: host.to?.machine, port: host.to?.port });
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const target = targetOf(aim);
  return (
    <Sheet title={`Point ${host.hostname} elsewhere`} unsaved={aim.machine !== host.to?.machine || aim.port !== host.to?.port} close={done}>
      <Form
        submit="Point here"
        ready={target ? true : "Choose a machine and a port"}
        does={async () => {
          if (!target) return;
          const answer = await api.host.point({ host: host.id, to: target });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Pointed ${host.hostname} elsewhere` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <Section title="Where it sends connections" says="Connections to the previous target are closed.">
          <MachinePortField holds={aim} set={setAim} nets={false} />
        </Section>
      </Form>
    </Sheet>
  );
}
