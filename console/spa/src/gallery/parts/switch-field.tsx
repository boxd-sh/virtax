import { useState } from "react";
import { SwitchField } from "@/ui/switch-field";

export const title = "SwitchField";

export default function SwitchFieldPart() {
  const [start, setStart] = useState(true);
  const [isolated, setIsolated] = useState(false);
  return (
    <div className="flex max-w-[520px] flex-col gap-l">
      <SwitchField label="Start it now" on={start} set={setStart} />
      <SwitchField label="Isolated" on={isolated} set={setIsolated} says="No network but its own: it cannot reach other machines or the internet." />
      <SwitchField label="Backups" on={true} set={() => undefined} says="Set by the cluster." off />
    </div>
  );
}
