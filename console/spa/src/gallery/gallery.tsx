import type { ComponentType } from "react";
import { Confirms } from "@/ui/confirm";
import { Notices } from "@/ui/notice";
import { TooltipProvider } from "@/ui/shadcn/tooltip";

const parts = import.meta.glob<{ default: ComponentType; title?: string }>("./parts/*.tsx", { eager: true });

export function Gallery() {
  const entries = Object.entries(parts).sort(([a], [b]) => a.localeCompare(b));
  return (
    <TooltipProvider delayDuration={400}>
      <div className="min-h-full bg-canvas">
        <Notices />
        <Confirms />
        <div className="mx-auto flex max-w-[1200px] flex-col gap-xxl px-page py-xl">
          <div className="flex items-center justify-between">
            <h1 className="text-page font-strong">The UI kit</h1>
            <div className="flex gap-s">
              <button className="rounded-m border border-line-strong bg-surface px-m text-body" onClick={() => document.documentElement.classList.remove("dark")}>Light</button>
              <button className="rounded-m border border-line-strong bg-surface px-m text-body" onClick={() => document.documentElement.classList.add("dark")}>Dark</button>
            </div>
          </div>
          {entries.map(([path, part]) => {
            const Part = part.default;
            const name = path.replace("./parts/", "").replace(".tsx", "");
            return (
              <section key={path} id={name} className="flex flex-col gap-l rounded-xl border border-line bg-surface p-xl">
                <h2 className="font-mono text-large font-strong text-muted">{part.title ?? name}</h2>
                <Part />
              </section>
            );
          })}
        </div>
      </div>
    </TooltipProvider>
  );
}
