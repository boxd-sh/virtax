import { useId } from "react";
import { Label } from "@/ui/shadcn/label";
import { Switch } from "@/ui/shadcn/switch";

export function SwitchField({ label, on, set, says, off }: { label: string; on: boolean; set: (on: boolean) => void; says?: string; off?: boolean }) {
  const id = useId();
  return (
    <div className="flex items-start gap-s">
      <Switch
        id={id}
        checked={on}
        onCheckedChange={set}
        disabled={off}
        aria-describedby={says ? `${id}-says` : undefined}
        className="mt-[2px]"
      />
      <div className="flex min-w-0 flex-col gap-hair">
        <Label htmlFor={id} className="text-body font-regular leading-[20px] text-text">
          {label}
        </Label>
        {says && (
          <p id={`${id}-says`} className="text-small text-muted">
            {says}
          </p>
        )}
      </div>
    </div>
  );
}
