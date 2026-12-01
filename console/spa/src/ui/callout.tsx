import type { ReactNode } from "react";
import { Alert, AlertDescription, AlertTitle } from "@/ui/shadcn/alert";

export type Tone = "note" | "warning" | "problem";

const looks: Record<Tone, { band: string; title: string }> = {
  note: { band: "bg-sunken", title: "text-text" },
  warning: { band: "bg-warning-soft", title: "text-warning" },
  problem: { band: "bg-danger-soft", title: "text-danger" },
};

export function Callout({ tone, title, children }: { tone: Tone; title: string; children?: ReactNode }) {
  return (
    <Alert role={tone === "note" ? "note" : "alert"} className={`flex flex-col gap-xs rounded-m border-0 px-m py-m text-text ${looks[tone].band}`}>
      <AlertTitle className={`line-clamp-none font-medium tracking-normal ${looks[tone].title}`}>{title}</AlertTitle>
      {children !== undefined && children !== null && <AlertDescription className="block text-text">{children}</AlertDescription>}
    </Alert>
  );
}
