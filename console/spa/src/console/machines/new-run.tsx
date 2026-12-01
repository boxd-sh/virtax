import type { Disk, Run } from "@/api/types/model";
import { ListField } from "@/ui/list-field";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";

type Ending = NonNullable<Run["whenItEnds"]>;

export function RunFields({ run, set, image }: { run: Run; set: (next: Run) => void; image?: Disk["says"] }) {
  return (
    <Section title="What it runs" says="Anything you leave out is taken from the image.">
      <div className="flex flex-col gap-l">
        <ListField
          label="Command"
          holds={run.command ?? []}
          set={(command) => set({ ...run, command: command.length > 0 ? command : undefined })}
          add="Add a word"
          example={image ? image.command.join(" ") : undefined}
          hint={image ? `The image runs ${image.command.join(" ")}.` : "One word per field, starting with the program."}
          optional
          mono
        />
        <ListField
          label="Arguments"
          holds={run.args ?? []}
          set={(args) => set({ ...run, args: args.length > 0 ? args : undefined })}
          add="Add an argument"
          hint={image && image.args.length > 0 ? `The image gives ${image.args.join(" ")}.` : undefined}
          optional
          mono
        />
        <div className="grid grid-cols-2 gap-m">
          <TextField label="Working directory" holds={run.workdir ?? ""} set={(workdir) => set({ ...run, workdir: workdir || undefined })} example={image?.workdir ?? "/app"} optional mono />
          <TextField label="User" holds={run.user ?? ""} set={(user) => set({ ...run, user: user || undefined })} example={image?.user ?? "root"} optional mono />
          <TextField label="Stop signal" holds={run.stopSignal ?? ""} set={(stopSignal) => set({ ...run, stopSignal: stopSignal || undefined })} example={image?.stopSignal ?? "TERM"} optional mono />
        </div>
        <SelectField<Ending>
          label="When the command ends"
          shape="segments"
          options={[
            { value: "stop", label: "Stop the machine" },
            { value: "restart", label: "Start it again" },
            { value: "restart-on-failure", label: "Start it again if it failed" },
          ]}
          chosen={run.whenItEnds ?? "stop"}
          choose={(whenItEnds) => set({ ...run, whenItEnds })}
        />
      </div>
    </Section>
  );
}
