import { useState } from "react";
import type { DnsRecord, RecordKind, Zone } from "@/api/types/names";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { ListField } from "@/ui/list-field";
import { tell } from "@/ui/notice";
import { NumberField } from "@/ui/number-field";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";

const kinds: { value: RecordKind; label: string; says: string; example: string }[] = [
  { value: "a", label: "A", says: "An IPv4 address", example: "203.0.113.7" },
  { value: "aaaa", label: "AAAA", says: "An IPv6 address", example: "2001:db8::7" },
  { value: "cname", label: "CNAME", says: "Another name that this one is an alias for", example: "app.example.net." },
  { value: "txt", label: "TXT", says: "A line of text, such as a proof for a service", example: "v=spf1 -all" },
  { value: "mx", label: "MX", says: "A mail server, preceded by its preference", example: "10 mail.example.com." },
  { value: "caa", label: "CAA", says: "Which authorities may issue certificates", example: '0 issue "letsencrypt.org"' },
];

export function RecordForm({ zone, record, done }: { zone: Zone; record: DnsRecord | "new"; done: () => void }) {
  const changing = record !== "new";
  const [name, setName] = useState(changing ? record.name : zone.domain);
  const [kind, setKind] = useState<RecordKind>(changing ? record.kind : "a");
  const [values, setValues] = useState<string[]>(changing ? record.values : [""]);
  const [ttl, setTtl] = useState<number | undefined>(changing ? record.ttl : 300);
  const [changed, setChanged] = useState(false);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const example = kinds.find((one) => one.value === kind)?.example;
  const touch =
    <T,>(set: (next: T) => void) =>
    (next: T) => {
      setChanged(true);
      set(next);
    };
  return (
    <Sheet title={changing ? `Change the ${kind.toUpperCase()} record of ${name}` : `New record in ${zone.domain}`} unsaved={changed} close={done}>
      <Form
        submit={changing ? "Save record" : "Add record"}
        ready={name === "" ? "Type the name" : values.every((value) => value === "") ? "Type at least one value" : ttl === undefined ? "Type the time to live" : true}
        does={async () => {
          if (ttl === undefined) return;
          const answer = await api.zone.set({ zone: zone.id, name, kind, values: values.filter((value) => value !== ""), ttl });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Saved the record of ${name}` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <Section title="The record" says="This replaces any record of the same name and kind that you made before.">
          <div className="flex flex-col gap-l">
            {changing ? (
              <p className="text-body">{`${kind.toUpperCase()} record of ${name}`}</p>
            ) : (
              <TextField label="Name" holds={name} set={touch(setName)} hint={`${zone.domain} itself, or a name under it.`} mono />
            )}
            {!changing && (
              <SelectField<RecordKind>
                label="Kind"
                shape="menu"
                options={kinds.map(({ value, label, says }) => ({ value, label, says }))}
                chosen={kind}
                choose={(next) => touch(setKind)(next ?? "a")}
              />
            )}
            <ListField label="Values" holds={values} set={touch(setValues)} add="Add a value" example={example} hint="The zone answers with all of them." mono />
            <NumberField label="Time to live" holds={ttl} set={touch(setTtl)} unit="seconds" least={1} hint="How long resolvers may cache the answer before asking again." />
          </div>
        </Section>
      </Form>
    </Sheet>
  );
}
