import { useState } from "react";
import type { AddressBlock } from "@/api/types/ingress";
import type { Host } from "@/api/types/names";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { BlocksField, blocksOf } from "./blocks-field";

export function HostAllow({ host, done }: { host: Host; done: () => void }) {
  const [blocks, setBlocks] = useState<AddressBlock[]>(host.from ?? []);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title={`Who may connect to ${host.hostname}`} unsaved={JSON.stringify(blocksOf(blocks) ?? []) !== JSON.stringify(host.from ?? [])} close={done}>
      <Form
        submit="Save"
        does={async () => {
          const answer = await api.host.allow({ host: host.id, from: blocksOf(blocks) });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Saved who may connect to ${host.hostname}` });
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
