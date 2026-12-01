import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { SwitchField } from "@/ui/switch-field";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { bytes, readable } from "./file-words";

export function FileRename({ machine, path, back }: { machine: Placed; path: string; back: () => void }) {
  const [to, setTo] = useState(path);
  const [overwrite, setOverwrite] = useState(false);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  return (
    <Sheet title={`Rename or move ${path}`} breadth="narrow" unsaved={to !== path} close={back}>
      <Form
        submit="Rename"
        ready={to === path || to === "" ? "Type a new path" : true}
        does={async () => {
          const answer = await api.fs.rename({ machine: machine.id, from: bytes(path), to: bytes(to), overwrite });
          if (failed(answer)) return setFailure(readable(answer));
          tell({ tone: "done", says: `Moved ${path} to ${to}` });
          back();
        }}
        cancel={back}
        failure={failure}
      >
        <TextField label="New path" holds={to} set={setTo} hint="A new name in the same directory, or a path anywhere in the machine. The move happens in a single step." mono />
        <SwitchField label="Replace what is there" on={overwrite} set={setOverwrite} says="If something already exists at the new path, it is replaced and lost. When this is off, the move is refused instead." />
      </Form>
    </Sheet>
  );
}
