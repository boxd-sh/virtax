import { useLayoutEffect, useRef, useState } from "react";
import { Tabs as ShadcnTabs, TabsList, TabsTrigger } from "@/ui/shadcn/tabs";

export type Tab<Key extends string> = { key: Key; label: string; count?: number };

export function Tabs<Key extends string>({ tabs, current, choose }: { tabs: Tab<Key>[]; current: Key; choose: (key: Key) => void }) {
  const list = useRef<HTMLDivElement>(null);
  const [under, setUnder] = useState<{ left: number; width: number } | undefined>(undefined);
  const [moved, setMoved] = useState(false);

  useLayoutEffect(() => {
    const element = list.current;
    if (!element) return;
    const measure = () => {
      const active = element.querySelector<HTMLElement>("[data-state=active]");
      if (active) setUnder({ left: active.offsetLeft, width: active.offsetWidth });
    };
    measure();
    const watching = new ResizeObserver(measure);
    watching.observe(element);
    return () => watching.disconnect();
  }, [current, tabs]);

  return (
    <ShadcnTabs value={current} onValueChange={(key) => {
      setMoved(true);
      choose(key as Key);
    }} className="gap-0">
      <TabsList
        ref={list}
        variant="line"
        aria-label="Tabs"
        className="relative flex h-control! w-full justify-start gap-l rounded-none border-b border-line p-0"
      >
        {tabs.map((tab) => (
          <TabsTrigger
            key={tab.key}
            value={tab.key}
            className="h-full! flex-none gap-xs rounded-none border-0 px-0 py-0 text-body! font-medium text-muted shadow-none transition-colors duration-quick after:hidden hover:text-text focus-visible:ring-[3px] focus-visible:ring-focus data-[state=active]:text-text dark:text-muted dark:data-[state=active]:text-text"
          >
            <span>{tab.label}</span>
            {tab.count !== undefined && <span className="font-regular text-faint tabular-nums">{tab.count}</span>}
          </TabsTrigger>
        ))}
        {under && (
          <span
            aria-hidden
            className={`pointer-events-none absolute -bottom-px left-0 h-[2px] bg-accent ease-settle ${moved ? "transition-[transform,width] duration-160" : ""}`}
            style={{ width: under.width, transform: `translateX(${under.left}px)` }}
          />
        )}
      </TabsList>
    </ShadcnTabs>
  );
}
