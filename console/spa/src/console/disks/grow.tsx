import { useState } from "react";
import type { Disk } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Callout } from "@/ui/callout";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Sheet } from "@/ui/sheet";
import { SizeField } from "@/ui/size-field";
import { api } from "../console";
import { called } from "../words";

export function Grow({ disk, close }: { disk: Disk; close: () => void }) {
  const [size, setSize] = useState<number | undefined>(disk.size);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const name = called(disk, disk.id);
  return (
    <Sheet title={`Grow ${name}`} breadth="narrow" unsaved={size !== disk.size} close={close}>
      <Form
        submit="Grow disk"
        ready={size !== undefined && size > disk.size ? true : "Type a size larger than the current one"}
        does={async () => {
          if (size === undefined) return;
          const answer = await api.disk.grow({ disk: disk.id, size });
          if (failed(answer)) {
            setFailure(answer);
            return;
          }
          tell({ tone: "done", says: `Grew ${name}` });
          close();
        }}
        cancel={close}
        failure={failure}
      >
        <Callout tone="warning" title="A disk can be made larger, never smaller">
          A running machine that uses the disk sees the new size immediately. In an oci machine, init grows the file system of a mounted disk; in an efi machine, the system inside grows its own.
        </Callout>
        <SizeField label="New size" holds={size} set={setSize} least={disk.size} hint="Must be larger than the current size." />
      </Form>
    </Sheet>
  );
}
