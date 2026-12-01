import { useState } from "react";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { StatusMark } from "@/ui/status";
import { Tabs } from "@/ui/tabs";

export const title = "Sheet";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
type Tab = "about" | "disks" | "console" | "events";

export default function SheetPart() {
  const [open, setOpen] = useState<"wide" | "narrow" | "form" | undefined>(undefined);
  const [tab, setTab] = useState<Tab>("about");
  return (
    <div className="flex flex-wrap gap-s">
      <Button does={() => setOpen("wide")}>Open a wide sheet</Button>
      <Button does={() => setOpen("narrow")}>Open a narrow sheet</Button>
      <Button does={() => setOpen("form")}>Open a form with changes</Button>
      {open === "wide" && (
        <Sheet
          title="web-1"
          breadth="wide"
          id={<CopyText value="m-7f3a9c2e5b1d4e8fa0c6" shorten />}
          mark={<StatusMark tone="good" label="running" />}
          labels={<Labels labels={{ env: "prod", team: "web" }} tags={["edge", "public"]} />}
          actions={
            <>
              <Button size="small" does={() => wait(800)}>
                Stop
              </Button>
              <ActionMenu actions={[{ label: "Reboot", does: () => wait(600), done: "Rebooted web-1" }, "line", { label: "Remove", emphasis: "danger", does: () => wait(600) }]} />
            </>
          }
          tabs={
            <Tabs<Tab>
              tabs={[
                { key: "about", label: "About" },
                { key: "disks", label: "Disks", count: 2 },
                { key: "console", label: "Console" },
                { key: "events", label: "Events", count: 14 },
              ]}
              current={tab}
              choose={setTab}
            />
          }
          close={() => setOpen(undefined)}
        >
          <div className="flex flex-col">
            <Section title="Machine">
              <Details of={{ cpus: 2, memory: "4 GiB" }} fields={{ Processors: (machine) => machine.cpus, Memory: (machine) => machine.memory, Worker: () => undefined }} />
            </Section>
            <Section title="Network" says="Where the machine can be reached.">
              <Details of={{ address: "10.0.0.7" }} fields={{ Address: (machine) => <CopyText value={machine.address} /> }} />
            </Section>
          </div>
        </Sheet>
      )}
      {open === "narrow" && (
        <Sheet title="Disk data-1" id={<CopyText value="d-31c0aa94e2b7" />} close={() => setOpen(undefined)}>
          <Details of={{ size: "20 GiB" }} fields={{ Size: (disk) => disk.size, Machine: () => undefined }} />
        </Sheet>
      )}
      {open === "form" && (
        <Sheet title="New machine" unsaved close={() => setOpen(undefined)}>
          <p className="text-body text-muted">Closing this sheet asks first, because the form in it has changes.</p>
        </Sheet>
      )}
    </div>
  );
}
