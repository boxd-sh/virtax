import type { Learner } from "@/api/types/cluster";
import { failed, type Failure } from "@/kit/failure";
import { Callout } from "@/ui/callout";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { useState } from "react";
import { api } from "../console";
import { close, go } from "../places";

export function JoinNode() {
  const [kind, setKind] = useState<Learner["kind"]>("worker");
  const [name, setName] = useState("");
  const [address, setAddress] = useState("");
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const ready: true | string = name === "" ? "Type the node's name" : address === "" ? "Type the address at which the control nodes can reach it" : true;

  return (
    <Sheet title="Add a node" breadth="narrow" unsaved={name !== "" || address !== ""} close={close}>
      <Form
        submit="Add node"
        ready={ready}
        failure={failure}
        cancel={close}
        does={async () => {
          const node: Learner = { kind, name, at: address };
          const answer = await api.cluster.join({ node });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Added ${name} to the cluster` });
          go({ at: "nodes", open: node.name });
        }}
      >
        <Callout tone="note" title="Before you add a node">
          Adding a node makes it a learning member of the cluster: from then on, the leader sends it every change. The node must already be set up and running with the cluster's configuration, including the node key. Without the key, it cannot learn the cluster's state or report anything to it. Control nodes are not added here; they are named in the configuration.
        </Callout>
        <Section title="Node">
          <div className="flex flex-col gap-l">
            <SelectField<Learner["kind"]>
              label="Kind"
              shape="cards"
              options={[
                { value: "worker", label: "Worker", says: "Runs machines. New machines can be placed on it as soon as it is serving." },
                { value: "ingress", label: "Ingress node", says: "Where traffic from outside enters the cluster. It holds the outside addresses named in its own configuration." },
              ]}
              chosen={kind}
              choose={(next) => setKind(next ?? "worker")}
            />
            <TextField label="Name" holds={name} set={setName} hint="The name set in the node's own configuration." example="worker-3" mono />
            <TextField
              label="Address"
              holds={address}
              set={setAddress}
              hint="A host name or IP address, without a port, at which the control nodes can reach the node."
              example="10.20.63.22"
              mono
            />
          </div>
        </Section>
      </Form>
    </Sheet>
  );
}
