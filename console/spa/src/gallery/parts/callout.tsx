import { Callout } from "@/ui/callout";

export const title = "Callout";

export default function CalloutPart() {
  return (
    <div className="flex max-w-[560px] flex-col gap-m">
      <Callout tone="note" title="This machine has no disks">
        It starts from its image each time and keeps nothing.
      </Callout>
      <Callout tone="warning" title="The worker is draining">
        New machines are not placed on it.
      </Callout>
      <Callout tone="problem" title="The certificate has expired">
        Connections to app.example.com fail until it is issued again.
      </Callout>
      <Callout tone="note" title="A title alone" />
    </div>
  );
}
