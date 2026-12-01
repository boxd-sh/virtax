import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { UsesService } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { called } from "../words";
import { ServicesField } from "./services-field";

export function ServicesForm({ machine, back }: { machine: Placed; back: () => void }) {
  const name = called(machine, machine.id);
  const [own] = useState<UsesService[]>(() => machine.inside?.services ?? []);
  const [services, setServices] = useState<UsesService[]>(own);
  const [failure, setFailure] = useState<Failure | undefined>();
  return (
    <Sheet title={`Guest services of ${name}`} breadth="narrow" close={back} unsaved={JSON.stringify(services) !== JSON.stringify(own)}>
      <Form
        submit="Save"
        does={async () => {
          const answer = await api.inside.services({ machine: machine.id, services });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Saved the guest services of ${name}` });
          back();
        }}
        cancel={back}
        failure={failure}
      >
        <p className="text-body text-text">The machine will have exactly these services. In a running machine, new services are started, services whose config changed receive the new config, and removed services are stopped.</p>
        <ServicesField holds={services} set={setServices} />
      </Form>
    </Sheet>
  );
}
