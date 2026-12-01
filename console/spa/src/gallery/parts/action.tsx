import { useState } from "react";
import { fail } from "@/kit/failure";
import { act, actOnEach, useActing } from "@/ui/action";
import { Button } from "@/ui/button";

export const title = "act and actOnEach";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
const machines = Array.from({ length: 12 }, (_, index) => `web-${index + 1}`);

export default function ActionPart() {
  const acting = useActing();
  const [chosen, setChosen] = useState<string[]>(machines);
  return (
    <div className="flex flex-col gap-l">
      <div className="flex flex-wrap gap-s">
        <Button does={() => act({ label: "Stop", does: () => wait(800), done: "Stopped web-1" })}>Stop web-1</Button>
        <Button
          emphasis="danger"
          does={() =>
            act({
              label: "Remove disk",
              does: () => wait(600).then(() => fail("conflict", "the disk is in use", { machine: "web-1" })),
              asks: { title: "Remove the disk data-1?", says: "Its data is lost for good. The machine it was on stays.", confirm: "Remove disk", typed: "data-1" },
              done: "Removed data-1",
            })
          }
        >
          Remove data-1
        </Button>
      </div>
      <div className="flex flex-wrap items-center gap-s">
        <Button
          does={async () => {
            const { worked } = await actOnEach(
              {
                label: "Start",
                each: (name: string) => wait(300 + Math.random() * 1200).then(() => (name.endsWith("3") || name.endsWith("7") ? fail("conflict", `${name} is already running`, { machine: name }) : undefined)),
                takes: (name) => !name.endsWith("12"),
                asks: (count) => ({ title: `Start ${count} machines?`, says: "Each one starts on its worker.", confirm: `Start ${count} machines` }),
                done: (count) => `Started ${count} machines`,
              },
              chosen,
            );
            setChosen((now) => now.filter((name) => !worked.includes(name)));
          }}
        >
          Start the chosen
        </Button>
        <Button emphasis="quiet" does={() => setChosen(machines)}>
          Choose all again
        </Button>
        <span className="text-small text-muted tabular-nums">{acting.working ? `${acting.working.done} of ${acting.working.of}` : `${chosen.length} chosen`}</span>
      </div>
      <div className="flex flex-wrap gap-xs">
        {machines.map((name) => (
          <span
            key={name}
            className={`rounded-s px-s py-hair font-mono text-small ${acting.busy.has(name) ? "bg-accent-soft text-accent" : chosen.includes(name) ? "bg-sunken text-text" : "text-faint"}`}
          >
            {name}
          </span>
        ))}
      </div>
    </div>
  );
}
