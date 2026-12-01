import { StatusMark } from "@/ui/status";

export const title = "StatusMark";

export default function StatusPart() {
  return (
    <div className="flex flex-col gap-m">
      <div className="flex flex-wrap items-center gap-s">
        <StatusMark tone="good" label="running" />
        <StatusMark tone="busy" label="starting" />
        <StatusMark tone="resting" label="stopped" />
        <StatusMark tone="warning" label="draining" />
        <StatusMark tone="bad" label="failed" />
      </div>
      <div className="flex flex-wrap items-center gap-s">
        <StatusMark tone="busy" label="stopping" toward="stopped" />
        <StatusMark tone="busy" label="starting" toward="running" />
      </div>
    </div>
  );
}
