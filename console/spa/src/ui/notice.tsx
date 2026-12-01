import { useEffect, useId, useSyncExternalStore } from "react";
import { CircleAlert, CircleCheck, CircleX, type LucideIcon } from "lucide-react";
import { toast } from "sonner";
import type { Failure } from "@/kit/failure";
import { Toaster } from "@/ui/shadcn/sonner";
import { Button } from "./button";
import { Problem } from "./problem";

export type Tone = "done" | "failed" | "partly";

export type Told = {
  tone: Tone;
  says: string;
  failures?: Failure[];
};

export const told: Told[] = [];

const most = 4;
const showing: { id: string | number; notice: Told }[] = [];

function gone(id: string | number) {
  const at = showing.findIndex((entry) => entry.id === id);
  if (at < 0) return;
  const [entry] = showing.splice(at, 1);
  const index = told.indexOf(entry.notice);
  if (index >= 0) told.splice(index, 1);
}

export function tell(notice: Told): void {
  told.push(notice);
  const id = toast.custom((id) => <Notice of={notice} close={() => toast.dismiss(id)} />, {
    duration: notice.tone === "done" ? 5000 : Infinity,
    onDismiss: (toasted) => gone(toasted.id),
    onAutoClose: (toasted) => gone(toasted.id),
  });
  showing.push({ id, notice });
  while (showing.length > most) {
    const oldest = showing[0];
    gone(oldest.id);
    toast.dismiss(oldest.id);
  }
}

const marks: Record<Tone, { icon: LucideIcon; colour: string }> = {
  done: { icon: CircleCheck, colour: "text-good" },
  failed: { icon: CircleX, colour: "text-danger" },
  partly: { icon: CircleAlert, colour: "text-warning" },
};

export function Notice({ of: notice, close }: { of: Told; close: () => void }) {
  const Mark = marks[notice.tone].icon;
  return (
    <div
      role={notice.tone === "done" ? "status" : "alert"}
      className="flex w-notice items-start gap-s rounded-l border border-raised-border bg-raised p-m text-body text-text shadow-menu"
    >
      <Mark aria-hidden className={`mt-hair size-4 shrink-0 ${marks[notice.tone].colour}`} />
      <div className="flex min-w-0 flex-1 flex-col gap-s pt-hair">
        <p className="text-body text-text">{notice.says}</p>
        {notice.failures?.map((failure, index) => <Problem key={index} of={failure} />)}
      </div>
      <div className="-my-xs -mr-xs shrink-0">
        <Button emphasis="quiet" size="small" does={close}>
          Close
        </Button>
      </div>
    </div>
  );
}

const hosts = new Map<string, string[]>();
const watching = new Set<() => void>();

export function useSoleHost(kind: string): boolean {
  const me = useId();
  useEffect(() => {
    hosts.set(kind, [...(hosts.get(kind) ?? []), me]);
    for (const listener of watching) listener();
    return () => {
      hosts.set(kind, (hosts.get(kind) ?? []).filter((host) => host !== me));
      for (const listener of watching) listener();
    };
  }, [kind, me]);
  return useSyncExternalStore(
    (listener) => {
      watching.add(listener);
      return () => watching.delete(listener);
    },
    () => hosts.get(kind)?.[0] === me,
  );
}

export function Notices() {
  if (!useSoleHost("notices")) return null;
  return (
    <Toaster
      position="bottom-right"
      expand
      visibleToasts={most}
      gap={8}
      offset={16}
      mobileOffset={16}
      style={{ zIndex: 50, ["--width" as string]: "380px" }}
      toastOptions={{
        unstyled: true,
        style: { transitionDuration: "160ms", transitionTimingFunction: "cubic-bezier(0.2, 0, 0, 1)" },
      }}
    />
  );
}
