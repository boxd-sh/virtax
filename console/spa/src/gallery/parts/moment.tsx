import type { ReactNode } from "react";
import { Moment } from "@/ui/moment";

export const title = "Moment";

const now = Date.now();
const at = (seconds: number) => new Date(now + seconds * 1000);

function Case({ heading, children }: { heading: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[120px_1fr] items-center gap-m">
      <span className="text-small text-faint">{heading}</span>
      <span className="text-body">{children}</span>
    </div>
  );
}

export default function MomentPart() {
  return (
    <div className="flex flex-col gap-s">
      <Case heading="ago">
        <span className="flex flex-wrap gap-l">
          <Moment at={at(-2)} form="ago" />
          <Moment at={at(-12)} form="ago" />
          <Moment at={at(-240)} form="ago" />
          <Moment at={at(-3 * 3600)} form="ago" />
          <Moment at={at(-2 * 86400)} form="ago" />
          <Moment at={at(29 * 86400 + 60)} form="ago" />
        </span>
      </Case>
      <Case heading="date">
        <Moment at={at(-3 * 86400)} form="date" />
      </Case>
      <Case heading="clock">
        <span className="flex flex-wrap gap-l">
          <Moment at={at(-60)} form="clock" />
          <Moment at={at(-3 * 86400)} form="clock" />
        </span>
      </Case>
      <Case heading="not there">
        <Moment at={undefined} form="ago" />
      </Case>
    </div>
  );
}
