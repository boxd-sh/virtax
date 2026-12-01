import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import { fail, failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { bytes, joined, readable } from "./file-words";
import { useHome } from "./files";

export function octal(typed: string, field: string): number | Failure {
  return /^[0-7]{1,4}$/.test(typed.trim()) ? parseInt(typed.trim(), 8) : fail("invalid", "permissions must be in octal, such as 0755", { field });
}

export function MakeDirectory({ machine, where, back }: { machine: Placed; where?: string; back: () => void }) {
  const home = useHome(machine, where);
  const here = home.state === "ready" ? home.value : (where ?? ".");
  const [name, setName] = useState("");
  const [mode, setMode] = useState("");
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title={`New directory in ${here}`} breadth="narrow" unsaved={name !== ""} close={back}>
      <Form
        submit="Make directory"
        ready={name === "" ? "Type a name" : true}
        does={async () => {
          const read = mode === "" ? undefined : octal(mode, "Permissions");
          if (failed(read)) return setFailure(read);
          const answer = await api.fs.mkdir({ machine: machine.id, path: bytes(joined(here, name)), mode: read });
          if (failed(answer)) return setFailure(readable(answer));
          tell({ tone: "done", says: `Made ${name}` });
          back();
        }}
        cancel={back}
        failure={failure}
      >
        <TextField label="Name" holds={name} set={setName} example="data" hint="If you type a path, any missing directories along it are made too." mono />
        <TextField label="Permissions" holds={mode} set={setMode} example="0755" hint="In octal. Defaults to 0755." optional mono />
      </Form>
    </Sheet>
  );
}
