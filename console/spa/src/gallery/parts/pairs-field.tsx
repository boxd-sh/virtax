import { useState } from "react";
import { PairsField } from "@/ui/pairs-field";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";

export const title = "PairsField";

type Where = "tcp" | "udp";

export default function PairsFieldPart() {
  const [env, setEnv] = useState<[string, string][]>([
    ["PORT", "8080"],
    ["LOG_LEVEL", "info"],
  ]);
  const [ports, setPorts] = useState<[string, Where][]>([["80", "tcp"]]);
  return (
    <div className="flex max-w-[640px] flex-col gap-xl">
      <PairsField<string>
        label="Environment"
        holds={env}
        set={setEnv}
        named="Name"
        value={(now, set) => <TextField label="Value" holds={now} set={set} mono />}
        blank=""
        add="Add variable"
        hint="Paste lines written KEY=value into a name to add them all."
      />
      <PairsField<Where>
        label="Ports"
        holds={ports}
        set={setPorts}
        named="Port"
        value={(now, set) => (
          <SelectField<Where>
            label="Protocol"
            shape="segments"
            bare
            options={[
              { value: "tcp", label: "TCP" },
              { value: "udp", label: "UDP" },
            ]}
            chosen={now}
            choose={(next) => set(next ?? "tcp")}
          />
        )}
        blank="tcp"
        add="Add port"
        optional
        problem={ports.some(([port]) => port === "") ? "Every port needs a number" : undefined}
      />
    </div>
  );
}
