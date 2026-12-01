import { useState } from "react";
import { fail } from "@/kit/failure";
import { Button } from "@/ui/button";
import { SelectionBar } from "@/ui/selection-bar";

export const title = "SelectionBar";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
const machines = ["web-1", "web-2", "web-3", "db-1", "db-2"];

export default function SelectionBarPart() {
  const [selected, setSelected] = useState<string[]>([]);
  return (
    <div className="flex flex-col gap-s">
      <div className="flex gap-s">
        <Button does={() => setSelected(machines.slice(0, 1))}>Select one</Button>
        <Button does={() => setSelected(machines)}>Select five</Button>
      </div>
      <p className="text-small text-faint">The bar floats at the bottom of the window while anything is selected; Escape clears it.</p>
      <SelectionBar
        selected={selected}
        noun={["machine", "machines"]}
        clear={() => setSelected([])}
        keep={setSelected}
        actions={[
          { label: "Start", each: () => wait(500 + Math.random() * 800), takes: (name) => name.startsWith("web"), done: (count) => `Started ${count} machines` },
          { label: "Pause", each: () => wait(400), takes: () => false, done: (count) => `Paused ${count} machines` },
          {
            label: "Remove",
            emphasis: "danger",
            each: (name) => wait(700).then(() => (name === "db-2" ? fail("conflict", "db-2 has a disk in use", { machine: "db-2" }) : undefined)),
            asks: (count) => ({ title: `Remove ${count} machines?`, says: "They stop at once and their disks go with them.", confirm: `Remove ${count} machines` }),
            done: (count) => `Removed ${count} machines`,
          },
          { label: "Stop", each: () => wait(600), done: (count) => `Stopped ${count} machines` },
        ]}
      />
    </div>
  );
}
