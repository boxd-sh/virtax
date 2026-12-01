import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/ui/lib/utils";
import { actOnEach, useActing, type ForEach } from "@/ui/action";
import { Button } from "@/ui/button";

const leaving = 160;

function opened(): boolean {
  return document.querySelector('[role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]') !== null;
}

export function SelectionBar<Row>({
  selected,
  noun,
  actions,
  clear,
  keep,
}: {
  selected: Row[];
  noun: [string, string];
  actions: ForEach<Row>[];
  clear: () => void;
  keep?: (rows: Row[]) => void;
}) {
  const count = selected.length;
  const { working } = useActing();
  const anchor = useRef<HTMLSpanElement>(null);
  const [home, setHome] = useState<HTMLElement | null>(null);
  const [inSheet, setInSheet] = useState(false);
  const [shown, setShown] = useState(count > 0);
  const [last, setLast] = useState(selected);
  const [mine, setMine] = useState(false);

  if (count > 0 && last !== selected) setLast(selected);

  useLayoutEffect(() => {
    const sheet = anchor.current?.closest<HTMLElement>('[data-slot="sheet-content"], [role="dialog"]') ?? null;
    setInSheet(sheet !== null);
    setHome(sheet ?? document.body);
  }, []);

  useEffect(() => {
    if (count > 0) {
      setShown(true);
      return;
    }
    const timer = setTimeout(() => setShown(false), leaving);
    return () => clearTimeout(timer);
  }, [count]);

  useEffect(() => {
    if (count === 0) return;
    const press = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (!inSheet && opened()) return;
      clear();
    };
    window.addEventListener("keydown", press);
    return () => window.removeEventListener("keydown", press);
  }, [count, clear, inSheet]);

  const rows = count > 0 ? selected : last;
  const many = rows.length;
  const ordered = [...actions].sort((a, b) => Number(a.emphasis === "danger") - Number(b.emphasis === "danger"));
  const said = mine && working ? `${working.done} of ${working.of}` : `${many} ${many === 1 ? noun[0] : noun[1]} selected`;

  const run = async (action: ForEach<Row>) => {
    setMine(true);
    try {
      const { worked, failed } = await actOnEach(action, rows);
      if (worked.length === 0 && failed.length === 0) return;
      const done = new Set<Row>(worked);
      const rest = rows.filter((row) => !done.has(row));
      if (keep) keep(rest);
      else if (rest.length === 0) clear();
    } finally {
      setMine(false);
    }
  };

  const bar = shown && (
    <div
      role="toolbar"
      aria-label={said}
      data-leaving={count === 0 || undefined}
      className={cn(
        "pointer-events-auto z-bar flex h-bar w-max max-w-[min(640px,calc(100%-32px))] items-center gap-m rounded-xl bg-text pr-s pl-l text-canvas shadow-floating",
        "animate-in fade-in-0 slide-in-from-bottom-4 duration-base ease-settle data-[leaving]:animate-out data-[leaving]:fade-out-0 data-[leaving]:slide-out-to-bottom-4 data-[leaving]:ease-leave data-[leaving]:fill-mode-forwards",
        "[&_[data-slot=button]]:shadow-none [&_[data-slot=button][data-variant=outline]]:border-canvas/20 [&_[data-slot=button][data-variant=outline]]:bg-transparent [&_[data-slot=button][data-variant=outline]]:text-canvas [&_[data-slot=button][data-variant=outline]:hover]:bg-canvas/10",
        "[&_[data-slot=button][data-variant=ghost]]:text-canvas/70 [&_[data-slot=button][data-variant=ghost]:hover]:bg-canvas/10 [&_[data-slot=button][data-variant=ghost]:hover]:text-canvas",
        inSheet ? "absolute bottom-xl left-1/2 -translate-x-1/2" : "fixed bottom-xl left-1/2 -translate-x-1/2 min-[960px]:left-[calc(var(--spacing-nav)+(100vw-var(--spacing-nav))/2)]",
      )}
    >
      <span className="shrink-0 pr-xs text-body font-medium whitespace-nowrap tabular-nums">{said}</span>
      <div className="flex min-w-0 items-center gap-s overflow-x-auto">
        {ordered.map((action) => {
          const taken = action.takes ? rows.filter(action.takes).length : many;
          const label = taken < many && taken > 0 ? `${action.label} ${taken}` : action.label;
          const off = taken === 0 ? `${action.label} applies to none of the selected ${noun[1]}` : false;
          return (
            <span
              key={action.label}
              className={cn(action.emphasis === "danger" && "[&_[data-slot=button]]:text-[#F0585D]! dark:[&_[data-slot=button]]:text-[#C9282F]!")}
            >
              <Button emphasis={action.emphasis === "primary" ? "primary" : action.emphasis === "quiet" ? "quiet" : action.emphasis ?? "plain"} size="small" off={off} does={() => run(action)}>
                {label}
              </Button>
            </span>
          );
        })}
      </div>
      <div className="ml-auto flex shrink-0 items-center gap-xs pl-xs">
        <Button emphasis="quiet" size="small" does={clear}>
          Clear
        </Button>
        <kbd className="rounded-s border border-canvas/20 px-xs font-mono text-tiny text-canvas/70">Esc</kbd>
      </div>
    </div>
  );

  return (
    <>
      <span ref={anchor} hidden />
      {home && bar && createPortal(bar, home)}
    </>
  );
}
