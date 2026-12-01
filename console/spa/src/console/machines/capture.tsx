import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { settled } from "../current";
import { Describing } from "../describe";
import { go, here } from "../places";
import { called } from "../words";

export function Capture({ machine, back }: { machine: Placed; back: () => void }) {
  const name = called(machine, machine.id);
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>();
  return (
    <Sheet title={`Capture a point of ${name}`} breadth="narrow" close={back}>
      <Form
        submit="Capture point"
        does={async () => {
          const point = await api.machine.capture({ machine: machine.id, ...described });
          if (failed(point)) return setFailure(point);
          tell({ tone: "done", says: `Captured a point of ${name}` });
          settled(() => api.point.ready({ point: point.id }));
          const now = here();
          if (now.at === "machines") go({ ...now, doing: undefined, tab: "points" });
          else back();
        }}
        cancel={back}
        failure={failure}
      >
        <Section title="What a point is">
          <p className="text-body text-text">
            A point records the whole machine at a single moment: its memory, processors, devices and every disk. A running machine is held for that instant and then keeps running; no data is copied. Any number of new machines can start from the point, and the original machine is not changed.
          </p>
        </Section>
        <Describing described={described} set={setDescribed} />
      </Form>
    </Sheet>
  );
}
