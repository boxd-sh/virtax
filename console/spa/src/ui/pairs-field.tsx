import type { ReactNode } from "react";
import { Button } from "@/ui/button";
import { Under } from "@/ui/list-field";
import { Inline, TextField, labelled } from "@/ui/text-field";

export function PairsField<Value>({
  label,
  holds,
  set,
  named,
  value,
  blank,
  add,
  hint,
  problem,
  optional,
}: {
  label: string;
  holds: [string, Value][];
  set: (pairs: [string, Value][]) => void;
  named: string;
  value: (now: Value, set: (next: Value) => void) => ReactNode;
  blank: Value;
  add: string;
  hint?: string;
  problem?: string;
  optional?: boolean;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-xs">
      <span className="text-small text-muted">{labelled(label, optional)}</span>
      <Inline.Provider value={true}>
        <div className="flex flex-col gap-xs">
          {holds.map(([name, now], at) => (
              <div key={at} className="flex min-w-0 items-center gap-xs">
                <div className="w-1/3 min-w-0 shrink-0">
                  <TextField
                    label={named}
                    holds={name}
                    mono
                    set={(typed) => set(holds.map((pair, here) => (here === at ? [typed, pair[1]] : pair)))}
                    onPaste={(event) => {
                      const pasted = event.clipboardData.getData("text");
                      const lines = pasted.split(/\r?\n/).filter((line) => line.includes("="));
                      if (lines.length === 0) return;
                      event.preventDefault();
                      const pairs = lines.map((line): [string, Value] => {
                        const cut = line.indexOf("=");
                        return [line.slice(0, cut).trim(), typeof blank === "string" ? (line.slice(cut + 1) as Value) : blank];
                      });
                      const into = name === "" ? pairs : [holds[at] as [string, Value], ...pairs];
                      set([...holds.slice(0, at), ...into, ...holds.slice(at + 1)]);
                    }}
                  />
                </div>
                <div className="min-w-0 flex-1">{value(now, (next) => set(holds.map((pair, here) => (here === at ? [pair[0], next] : pair))))}</div>
                <Button emphasis="quiet" size="small" does={() => set(holds.filter((_, here) => here !== at))}>
                  Remove
                </Button>
              </div>
          ))}
        </div>
      </Inline.Provider>
      <div>
        <Button emphasis="quiet" size="small" does={() => set([...holds, ["", blank]])}>
          {add}
        </Button>
      </div>
      <Under problem={problem} hint={hint} />
    </div>
  );
}
