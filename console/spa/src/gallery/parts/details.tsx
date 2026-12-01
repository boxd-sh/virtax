import { useState } from "react";
import { Button } from "@/ui/button";
import { ByteCount } from "@/ui/byte-count";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { StatusMark } from "@/ui/status";

export const title = "Details";

type Machine = { id: string; name: string; memory: number; made: Date; labels: Record<string, string>; worker?: string };

const machine: Machine = { id: "m-7f3a9c2e5b1d4e8fa0c6", name: "web-1", memory: 4 * 1024 ** 3, made: new Date(Date.now() - 3 * 3600_000), labels: { env: "prod", team: "web" } };

const fields = {
  Id: (of: Machine) => <CopyText value={of.id} shorten />,
  Name: (of: Machine) => of.name,
  State: () => <StatusMark tone="good" label="running" />,
  Memory: (of: Machine) => <ByteCount of={of.memory} />,
  Made: (of: Machine) => <Moment at={of.made} form="ago" />,
  Labels: (of: Machine) => <Labels labels={of.labels} />,
  Worker: (of: Machine) => of.worker,
};

export default function DetailsPart() {
  const [coming, setComing] = useState(false);
  return (
    <div className="flex max-w-[560px] flex-col gap-l">
      <div>
        <Button size="small" does={() => setComing(!coming)}>
          {coming ? "Show the machine" : "Show it still coming"}
        </Button>
      </div>
      <Details of={coming ? undefined : machine} fields={fields} />
    </div>
  );
}
