import { useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Badge } from "@/ui/shadcn/badge";
import { Hint } from "./button";

const chip = "h-5 shrink-0 gap-0 rounded-s border-0 bg-sunken px-xs py-hair font-mono text-small! leading-4 font-regular text-text";

function Chip({ children }: { children: ReactNode }) {
  return (
    <Badge variant="secondary" className={chip}>
      {children}
    </Badge>
  );
}

function chipsOf(labels: Record<string, string> | undefined, tags: string[] | undefined): { key: string; shown: ReactNode }[] {
  const keyed = Object.entries(labels ?? {})
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([key, value]) => ({
      key: `label:${key}`,
      shown: (
        <>
          <span className="text-muted">{key}=</span>
          <span>{value}</span>
        </>
      ),
    }));
  const worded = [...(tags ?? [])].sort((a, b) => a.localeCompare(b)).map((tag) => ({ key: `tag:${tag}`, shown: tag }));
  return [...keyed, ...worded];
}

export function Labels({ labels, tags, fit = "line" }: { labels?: Record<string, string>; tags?: string[]; fit?: "line" | "all" }) {
  const chips = chipsOf(labels, tags);
  const box = useRef<HTMLDivElement>(null);
  const [fits, setFits] = useState(chips.length);

  useLayoutEffect(() => {
    if (fit !== "line") return;
    const element = box.current;
    if (!element) return;
    const measure = () => {
      const width = element.clientWidth;
      const sizes = [...element.querySelectorAll<HTMLElement>("[data-measure] > [data-slot=badge]")].map((each) => each.offsetWidth);
      const more = 40;
      let used = 0;
      let count = 0;
      for (const [index, size] of sizes.entries()) {
        const next = used + (count > 0 ? 4 : 0) + size;
        const room = index === sizes.length - 1 ? width : width - more;
        if (next > room) break;
        used = next;
        count += 1;
      }
      setFits(count);
    };
    measure();
    const watching = new ResizeObserver(measure);
    watching.observe(element);
    return () => watching.disconnect();
  }, [fit, labels, tags]);

  if (chips.length === 0) return <span className="text-faint">—</span>;

  if (fit === "all") {
    return (
      <div className="flex flex-wrap gap-xs">
        {chips.map((each) => (
          <Chip key={each.key}>{each.shown}</Chip>
        ))}
      </div>
    );
  }

  const rest = chips.length - fits;
  return (
    <div ref={box} className="relative flex w-full min-w-0 items-center gap-xs overflow-hidden">
      <div data-measure aria-hidden className="invisible absolute top-0 left-0 flex gap-xs">
        {chips.map((each) => (
          <Chip key={each.key}>{each.shown}</Chip>
        ))}
      </div>
      {chips.slice(0, fits).map((each) => (
        <Chip key={each.key}>{each.shown}</Chip>
      ))}
      {rest > 0 && (
        <Hint
          says={
            <div className="flex max-w-[296px] flex-wrap gap-xs py-hair">
              {chips.map((each) => (
                <Chip key={each.key}>{each.shown}</Chip>
              ))}
            </div>
          }
        >
          <span tabIndex={0} className="inline-flex shrink-0 rounded-s outline-none focus-visible:ring-[3px] focus-visible:ring-focus">
            <Chip>{`+${rest}`}</Chip>
          </span>
        </Hint>
      )}
    </div>
  );
}
