import { useState } from "react";
import type { AddressBlock, PublicPort } from "@/api/types/ingress";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { BlocksField, blocksOf } from "./blocks-field";
import { portCalled } from "./port-actions";

export function sameBlocks(typed: AddressBlock[], had: AddressBlock[] | undefined): boolean {
  return (blocksOf(typed) ?? []).join(",") === (had ?? []).join(",");
}

export function PortAllow({ port, done }: { port: PublicPort; done: () => void }) {
  const [blocks, setBlocks] = useState<AddressBlock[]>(port.from ?? []);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title={`Who may connect to ${portCalled(port)}`} unsaved={!sameBlocks(blocks, port.from)} close={done}>
      <Form
        submit="Save"
        does={async () => {
          const answer = await api.port.allow({ port: port.id, from: blocksOf(blocks) });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Saved who may connect to ${portCalled(port)}` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <Section title="Who may connect" says="Connections from callers who are no longer allowed are closed.">
          <BlocksField holds={blocks} set={setBlocks} />
        </Section>
      </Form>
    </Sheet>
  );
}
