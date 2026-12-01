import { useState } from "react";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go } from "../places";

export function NewZone() {
  const [domain, setDomain] = useState("");
  const [described, setDescribed] = useState<Described>({});
  const [changed, setChanged] = useState(false);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title="New zone" unsaved={changed} close={close}>
      <Form
        submit="Create zone"
        ready={domain === "" ? "Type the domain" : true}
        does={async () => {
          const answer = await api.zone.create({ domain, ...described });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Created the zone ${domain}` });
          go({ at: "zones", open: answer.id });
        }}
        cancel={close}
        failure={failure}
      >
        <Section title="The domain">
          <TextField
            label="Domain"
            holds={domain}
            set={(typed) => {
              setChanged(true);
              setDomain(typed);
            }}
            example="example.com"
            hint="The cluster answers DNS for this domain and every name under it. Nothing in it resolves from outside until the zone above it hands it to the cluster's name servers."
            mono
          />
        </Section>
        <Describing
          described={described}
          set={(next) => {
            setChanged(true);
            setDescribed(next);
          }}
        />
      </Form>
    </Sheet>
  );
}
