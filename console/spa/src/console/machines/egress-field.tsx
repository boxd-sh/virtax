import { useState } from "react";
import type { AddressBlock, PortNumber, Ports } from "@/api/types/ingress";
import type { Egress, Rule } from "@/api/types/model";
import { AddButton, RemoveButton } from "@/ui/button";
import { ListField } from "@/ui/list-field";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";

type Way = "everything" | "nothing" | "rules";

function written(port: PortNumber | Ports): string {
  return typeof port === "number" ? String(port) : `${port.from}-${port.to}`;
}

function read(typed: string): PortNumber | Ports | undefined {
  const one = /^\s*(\d+)\s*$/.exec(typed);
  if (one) return Number(one[1]);
  const span = /^\s*(\d+)\s*-\s*(\d+)\s*$/.exec(typed);
  if (span) return { from: Number(span[1]), to: Number(span[2]) };
  return undefined;
}

function PortsField({ holds, set }: { holds: Rule["ports"]; set: (ports: Rule["ports"]) => void }) {
  const [typed, setTyped] = useState<string[]>(() => (holds ?? []).map(written));
  const parsed = (strings: string[]) => strings.map(read).filter((port) => port !== undefined);
  if (JSON.stringify(parsed(typed)) !== JSON.stringify(holds ?? [])) setTyped((holds ?? []).map(written));
  return (
    <ListField
      label="Ports"
      holds={typed}
      set={(next) => {
        setTyped(next);
        const ports = parsed(next);
        set(ports.length > 0 ? ports : undefined);
      }}
      add="Add a port or a span"
      example="443 or 8000-8100"
      hint="Leave empty to match every port."
      optional
      mono
    />
  );
}

export function EgressField({ holds, set }: { holds: Egress | undefined; set: (next: Egress) => void }) {
  const way: Way = holds === undefined || holds === true ? "everything" : holds === false ? "nothing" : "rules";
  const rules: Rule[] = Array.isArray(holds) ? holds : [];
  const change = (at: number, next: Rule) => set(rules.map((rule, here) => (here === at ? next : rule)));
  return (
    <div className="flex flex-col gap-l">
      <SelectField<Way>
        label="May send to the outside"
        shape="cards"
        options={[
          { value: "everything", label: "Everything", says: "All traffic may leave through this net." },
          { value: "nothing", label: "Nothing", says: "No traffic leaves for the outside. Machines on the same network can still reach each other." },
          { value: "rules", label: "By rules", says: "Rules are checked in order, and the first match decides. Traffic that matches no rule may leave." },
        ]}
        chosen={way}
        choose={(next) => set(next === "nothing" ? false : next === "rules" ? rules : true)}
      />
      {way === "rules" && (
        <div className="flex flex-col gap-xl">
          {rules.map((rule, at) => (
            <div key={at} className="flex flex-wrap items-start gap-m">
              <SelectField<Rule["action"]>
                label={`Rule ${at + 1}`}
                shape="segments"
                options={[
                  { value: "allow", label: "Allow" },
                  { value: "deny", label: "Deny" },
                ]}
                chosen={rule.action}
                choose={(action) => action && change(at, { ...rule, action })}
              />
              <TextField
                label="To"
                holds={rule.to}
                set={(to) => change(at, { ...rule, to: to as AddressBlock })}
                example="203.0.113.0/24"
                hint="Outside addresses, written as an address and a prefix length, such as 203.0.113.0/24."
                mono
                className="min-w-[200px] flex-1"
              />
              <SelectField<NonNullable<Rule["protocol"]>>
                label="Protocol"
                shape="segments"
                none="Any"
                options={[
                  { value: "tcp", label: "TCP" },
                  { value: "udp", label: "UDP" },
                  { value: "icmp", label: "ICMP" },
                ]}
                chosen={rule.protocol}
                choose={(protocol) => change(at, { ...rule, protocol })}
              />
              <div className="flex basis-full items-start gap-m">
                <div className="min-w-0 flex-1">
                  <PortsField holds={rule.ports} set={(ports) => change(at, { ...rule, ports })} />
                </div>
                <div className="box-content flex h-control items-center pt-5">
                  <RemoveButton does={() => set(rules.filter((_, here) => here !== at))} label="Remove rule" />
                </div>
              </div>
            </div>
          ))}
          <div>
            <AddButton does={() => set([...rules, { action: "deny", to: "0.0.0.0/0" as AddressBlock }])}>Add a rule</AddButton>
          </div>
        </div>
      )}
    </div>
  );
}
