import { useState } from "react";
import { fail, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { NumberField } from "@/ui/number-field";
import { SelectField } from "@/ui/select-field";
import { SwitchField } from "@/ui/switch-field";
import { TextField } from "@/ui/text-field";

export const title = "Form";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

function MachineForm({ failing }: { failing: boolean }) {
  const [name, setName] = useState(failing ? "web-1" : "");
  const [processors, setProcessors] = useState<number | undefined>(2);
  const [image, setImage] = useState<string | undefined>("ubuntu-24.04");
  const [start, setStart] = useState(true);
  const [failure, setFailure] = useState<Failure | undefined>(failing ? fail("conflict", "A machine named web-1 is already there", { field: "name", machine: "web-1" }) : undefined);
  const [sent, setSent] = useState(0);
  return (
    <div className="flex h-[440px] w-form flex-col overflow-y-auto rounded-l border border-line bg-surface px-xl pt-xl">
      <Form
        submit="Create machine"
        ready={name === "" ? "Type a name first" : true}
        failure={failure}
        cancel={() => {
          setFailure(undefined);
          setName("");
        }}
        does={async () => {
          await wait(1200);
          setSent((count) => count + 1);
          setFailure(failing ? fail("conflict", `A machine named ${name} is already there`, { field: "name", machine: name }) : undefined);
        }}
      >
        <TextField label="Name" holds={name} set={setName} mono example="web-1" hint="Lower-case letters, digits and dashes." />
        <NumberField label="Processors" holds={processors} set={setProcessors} unit="processors" least={1} most={16} />
        <SelectField
          label="Image"
          shape="menu"
          options={[
            { value: "ubuntu-24.04", label: "ubuntu-24.04" },
            { value: "debian-12", label: "debian-12" },
          ]}
          chosen={image}
          choose={setImage}
        />
        <SwitchField label="Start it now" on={start} set={setStart} />
        <p className="font-mono text-small text-faint">{`sent ${sent} times`}</p>
      </Form>
    </div>
  );
}

export default function FormPart() {
  return (
    <div className="flex flex-wrap gap-xl">
      <MachineForm failing={false} />
      <MachineForm failing />
    </div>
  );
}
