import { fail } from "@/kit/failure";
import { ActionMenu } from "@/ui/menu";

export const title = "ActionMenu";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

export default function MenuPart() {
  return (
    <div className="flex items-center gap-l">
      <ActionMenu
        actions={[
          { label: "Start", does: () => wait(600), done: "Started web-1" },
          { label: "Pause", does: () => wait(600), off: "Only a running machine can be paused" },
          { label: "Reboot", does: () => wait(1200), done: "Rebooted web-1" },
          "line",
          { label: "Copy id", does: async () => undefined },
          "line",
          {
            label: "Remove",
            emphasis: "danger",
            does: () => wait(600).then(() => fail("conflict", "the machine is running", { machine: "web-1" })),
            asks: { title: "Remove web-1?", says: "The machine is gone for good. Its disks stay.", confirm: "Remove machine", typed: "web-1" },
            done: "Removed web-1",
          },
        ]}
      />
      <span className="text-small text-faint">A press opens the menu</span>
    </div>
  );
}
