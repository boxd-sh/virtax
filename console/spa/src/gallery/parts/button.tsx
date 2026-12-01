import type { ReactNode } from "react";
import { Button, type Emphasis } from "@/ui/button";

export const title = "Button";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
const emphases: Emphasis[] = ["plain", "primary", "danger", "quiet"];

function Case({ heading, children }: { heading: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-s">
      <h3 className="text-small text-faint">{heading}</h3>
      <div className="flex flex-wrap items-center gap-s">{children}</div>
    </div>
  );
}

export default function ButtonPart() {
  return (
    <div className="flex flex-col gap-l">
      <Case heading="Each emphasis, normal">
        {emphases.map((emphasis) => (
          <Button key={emphasis} emphasis={emphasis} does={() => wait(1500)}>
            {emphasis === "primary" ? "New machine" : emphasis === "danger" ? "Remove" : emphasis === "quiet" ? "Cancel" : "Stop"}
          </Button>
        ))}
      </Case>
      <Case heading="Each emphasis, small">
        {emphases.map((emphasis) => (
          <Button key={emphasis} emphasis={emphasis} size="small" does={() => wait(1500)}>
            {emphasis === "primary" ? "New machine" : emphasis === "danger" ? "Remove" : emphasis === "quiet" ? "Cancel" : "Stop"}
          </Button>
        ))}
      </Case>
      <Case heading="Off, with why on hover">
        {emphases.map((emphasis) => (
          <Button key={emphasis} emphasis={emphasis} does={() => undefined} off="Only a running machine can be paused">
            Pause
          </Button>
        ))}
      </Case>
      <Case heading="Busy">
        {emphases.map((emphasis) => (
          <Button key={emphasis} emphasis={emphasis} does={() => undefined} busy>
            Starting
          </Button>
        ))}
        {emphases.map((emphasis) => (
          <Button key={`small-${emphasis}`} emphasis={emphasis} size="small" does={() => undefined} busy>
            Starting
          </Button>
        ))}
      </Case>
    </div>
  );
}
