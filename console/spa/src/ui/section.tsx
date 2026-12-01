import type { ReactNode } from "react";
import { Separator } from "@/ui/shadcn/separator";

export function Section({ title, says, actions, children }: { title: string; says?: string; actions?: ReactNode; children?: ReactNode }) {
  return (
    <section className="flex flex-col">
      <Separator className="my-xl hidden bg-line [section+section>&]:block" />
      <div className="flex min-h-small items-center justify-between gap-m">
        <h2 className="text-small font-strong tracking-[0.06em] text-muted uppercase">{title}</h2>
        {actions && <div className="flex shrink-0 items-center gap-s">{actions}</div>}
      </div>
      {says && <p className="text-small text-faint">{says}</p>}
      {children !== undefined && children !== null && <div className="mt-s">{children}</div>}
    </section>
  );
}
