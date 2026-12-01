import { useState } from "react";
import type { Gateway, PublicKey } from "@/api/types/gateways";
import type { Described } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { ListField } from "@/ui/list-field";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Describing } from "../describe";
import { gatewayCalled } from "./gateway-actions";

export function usersOf(users: string[]): string[] | undefined {
  const named = users.map((user) => user.trim()).filter((user) => user !== "");
  return named.length === 0 ? undefined : named;
}

export function KeyFields({ holds, set, users, setUsers }: { holds: string; set: (typed: string) => void; users: string[]; setUsers: (users: string[]) => void }) {
  return (
    <div className="flex flex-col gap-l">
      <TextField
        label="Public key"
        lines="many"
        holds={holds}
        set={set}
        example="ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA… ana@laptop"
        hint="The public key, in OpenSSH's one-line format, such as the line in ~/.ssh/id_ed25519.pub. Never the private key."
        mono
      />
      <ListField label="May sign in as" holds={users} set={setUsers} add="Add a user" example="root" hint="The users inside the machine this key may sign in as. Leave empty to allow any user." optional mono />
    </div>
  );
}

export function GatewayKey({ gateway, done }: { gateway: Gateway; done: () => void }) {
  const name = gatewayCalled(gateway);
  const [key, setKey] = useState("");
  const [users, setUsers] = useState<string[]>([]);
  const [described, setDescribed] = useState<Described>({});
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title={`Add a key to ${name}`} unsaved={key !== ""} close={done}>
      <Form
        submit="Add key"
        ready={key.trim() === "" ? "Paste a public key" : true}
        does={async () => {
          const answer = await api.gateway.authorize({ gateway: gateway.id, key: key.trim() as PublicKey, users: usersOf(users), ...described });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Added a key to ${name}: ${answer.fingerprint}` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <Section title="The key">
          <KeyFields holds={key} set={setKey} users={users} setUsers={setUsers} />
        </Section>
        <Describing described={described} set={setDescribed} />
      </Form>
    </Sheet>
  );
}
