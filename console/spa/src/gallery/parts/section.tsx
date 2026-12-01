import { Button } from "@/ui/button";
import { Details } from "@/ui/details";
import { Section } from "@/ui/section";

export const title = "Section";

export default function SectionPart() {
  return (
    <div className="flex max-w-[560px] flex-col">
      <Section title="Machine" actions={<Button size="small" does={() => undefined}>Change</Button>}>
        <Details of={{ cpus: 2 }} fields={{ Processors: (machine) => machine.cpus, Memory: () => "4 GiB" }} />
      </Section>
      <Section title="Network" says="Where the machine can be reached.">
        <Details of={{ address: "10.0.0.7" }} fields={{ Address: (machine) => machine.address }} />
      </Section>
      <Section title="Labels" />
    </div>
  );
}
