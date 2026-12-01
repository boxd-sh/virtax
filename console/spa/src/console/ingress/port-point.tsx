import { useState } from "react";
import type { PublicPort } from "@/api/types/ingress";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { SwitchField } from "@/ui/switch-field";
import { api } from "../console";
import { portCalled } from "./port-actions";
import { aimed, MachinePortField, type Aim } from "./target-field";

export function PortPoint({ port, done }: { port: PublicPort; done: () => void }) {
  const [nowhere, setNowhere] = useState(false);
  const [aim, setAim] = useState<Aim>({ ...port.to });
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const target = aimed(aim);
  const moved = aim.machine !== port.to?.machine || aim.net !== port.to?.net || aim.port !== port.to?.port;
  return (
    <Sheet title={`Point ${portCalled(port)} elsewhere`} unsaved={moved || nowhere} close={done}>
      <Form
        submit={nowhere ? "Point at nothing" : "Point here"}
        ready={nowhere || target !== undefined ? true : "Choose a machine, a net and a port"}
        does={async () => {
          const answer = await api.port.point({ port: port.id, to: nowhere ? undefined : target });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Pointed ${portCalled(port)} elsewhere` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <Section title="Where it sends what arrives" says="Connections to the previous target are closed.">
          <div className="flex flex-col gap-l">
            <SwitchField label="Point at nothing" on={nowhere} set={setNowhere} says="Incoming traffic is dropped, and the port remains yours." />
            {!nowhere && <MachinePortField holds={aim} set={setAim} nets />}
          </div>
        </Section>
      </Form>
    </Sheet>
  );
}
