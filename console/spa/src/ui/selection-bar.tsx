import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/ui/lib/utils";
import { actOnEach, useActing, type ForEach } from "@/ui/action";
import { Button } from "@/ui/button";
import { ActionMenu } from "@/ui/menu";

const leaving = 160;
const narrowPage = 960;

function pixels(name: string): number {
  return parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name)) || 0;
}

function width(element: Element | null): number {
  return element?.getBoundingClientRect().width ?? 0;
}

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
  const [fit, setFit] = useState(actions.length);
  const barRef = useRef<HTMLDivElement>(null);
  const countRef = useRef<HTMLSpanElement>(null);
  const endRef = useRef<HTMLDivElement>(null);
  const measureRef = useRef<HTMLDivElement>(null);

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
      if (opened()) return;
      clear();
    };
    window.addEventListener("keydown", press);
    return () => window.removeEventListener("keydown", press);
  }, [count, clear]);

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

  const shownActions = ordered.map((action) => {
    const taken = action.takes ? rows.filter(action.takes).length : many;
    const label = taken < many && taken > 0 ? `${action.label} ${taken}` : action.label;
    const off = taken === 0 ? `${action.label} does not apply to any of the selected ${noun[1]}` : undefined;
    return { action, label, off };
  });
  const labels = shownActions.map((one) => one.label).join("\n");

  useLayoutEffect(() => {
    if (!shown || !home) return;
    const measure = () => {
      const bar = barRef.current;
      const measured = measureRef.current;
      if (!bar || !measured) return;
      const space = inSheet ? home.clientWidth : window.innerWidth >= narrowPage ? window.innerWidth - pixels("--spacing-nav") : window.innerWidth;
      const widest = space - 2 * pixels("--spacing-xl");
      const style = getComputedStyle(bar);
      const gap = parseFloat(style.columnGap) || 0;
      const fixed = (parseFloat(style.paddingLeft) || 0) + (parseFloat(style.paddingRight) || 0) + width(countRef.current) + width(endRef.current) + 2 * gap;
      const items = [...measured.children];
      const menu = width(items.at(-1) ?? null);
      const widths = items.slice(0, -1).map(width);
      const between = parseFloat(getComputedStyle(measured).columnGap) || 0;
      const room = widest - fixed;
      const taking = (count: number) => widths.slice(0, count).reduce((sum, one) => sum + one, 0) + between * Math.max(count - 1, 0);
      if (taking(widths.length) <= room) return setFit(widths.length);
      let count = widths.length - 1;
      while (count > 0 && taking(count) + (count > 0 ? between : 0) + menu > room) count--;
      setFit(count);
    };
    measure();
    const watching = new ResizeObserver(measure);
    for (const watched of [home, countRef.current, endRef.current, measureRef.current]) if (watched) watching.observe(watched);
    window.addEventListener("resize", measure);
    return () => {
      watching.disconnect();
      window.removeEventListener("resize", measure);
    };
  }, [shown, home, inSheet, labels, said]);

  const button = ({ action, label, off }: (typeof shownActions)[number], acting: boolean) => (
    <span
      key={action.label}
      className={cn(action.emphasis === "danger" && "[&_[data-slot=button]]:text-[#F0585D]! dark:[&_[data-slot=button]]:text-[#C9282F]!")}
    >
      <Button
        emphasis={action.emphasis === "primary" ? "primary" : action.emphasis === "quiet" ? "quiet" : action.emphasis ?? "plain"}
        size="small"
        off={off ?? false}
        does={acting ? () => run(action) : async () => undefined}
      >
        {label}
      </Button>
    </span>
  );
  const inline = shownActions.slice(0, fit);
  const folded = shownActions.slice(fit);

  const bar = shown && (
    <div
      ref={barRef}
      role="toolbar"
      aria-label={said}
      data-leaving={count === 0 || undefined}
      className={cn(
        "pointer-events-auto z-bar flex h-bar w-max items-center gap-m rounded-xl bg-text pr-s pl-l text-canvas shadow-floating",
        "animate-in fade-in-0 slide-in-from-bottom-4 duration-base ease-settle data-[leaving]:animate-out data-[leaving]:fade-out-0 data-[leaving]:slide-out-to-bottom-4 data-[leaving]:ease-leave data-[leaving]:fill-mode-forwards",
        "[&_[data-slot=button]]:shadow-none [&_[data-slot=button][data-variant=outline]]:border-canvas/20 [&_[data-slot=button][data-variant=outline]]:bg-transparent [&_[data-slot=button][data-variant=outline]]:text-canvas [&_[data-slot=button][data-variant=outline]:hover]:bg-canvas/10",
        "[&_[data-slot=button][data-variant=ghost]]:text-canvas/70 [&_[data-slot=button][data-variant=ghost]:hover]:bg-canvas/10 [&_[data-slot=button][data-variant=ghost]:hover]:text-canvas",
        "[&_button[aria-haspopup=menu]]:text-canvas/70 [&_button[aria-haspopup=menu]:hover]:bg-canvas/10 [&_button[aria-haspopup=menu]:hover]:text-canvas [&_button[aria-haspopup=menu][aria-expanded=true]]:bg-canvas/10 [&_button[aria-haspopup=menu][aria-expanded=true]]:text-canvas",
        inSheet
          ? "absolute bottom-xl left-1/2 max-w-[calc(100%-2*var(--spacing-xl))] -translate-x-1/2"
          : "fixed bottom-xl left-1/2 max-w-[calc(100vw-2*var(--spacing-xl))] -translate-x-1/2 min-[960px]:left-[calc(var(--spacing-nav)+(100vw-var(--spacing-nav))/2)] min-[960px]:max-w-[calc(100vw-var(--spacing-nav)-2*var(--spacing-xl))]",
      )}
    >
      <span ref={countRef} className="shrink-0 pr-xs text-body font-medium whitespace-nowrap tabular-nums">
        {said}
      </span>
      <div className="flex min-w-0 items-center gap-s">
        {inline.map((one) => button(one, true))}
        {folded.length > 0 && (
          <ActionMenu
            side="top"
            label={`More actions for the selected ${noun[1]}`}
            actions={folded.map(({ action, label, off }) => ({ label, emphasis: action.emphasis, off, does: () => run(action) }))}
          />
        )}
      </div>
      <div ref={endRef} className="ml-auto flex shrink-0 items-center gap-xs pl-xs">
        <Button emphasis="quiet" size="small" does={clear}>
          Clear
        </Button>
        <kbd className="rounded-s border border-canvas/20 px-xs font-mono text-tiny text-canvas/70">Esc</kbd>
      </div>
      <div ref={measureRef} aria-hidden inert className="pointer-events-none invisible absolute top-0 left-0 flex w-max items-center gap-s">
        {shownActions.map((one) => button(one, false))}
        <ActionMenu actions={[]} />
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
