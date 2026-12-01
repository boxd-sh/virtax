import { GivesWay } from "@/ui/gives-way";
import type { Phase } from "@/ui/loading";
import { createContext, useContext, useEffect, useId, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { Fills } from "./fill";
import { Dialog as SheetPrimitive } from "radix-ui";
import { Sheet as ShadcnSheet, SheetTitle } from "@/ui/shadcn/sheet";
import { Button } from "./button";
import { Confirm } from "./confirm";

export type Breadth = "narrow" | "wide";

type Placed = { me: string; depth: number; since: number };

let stack: Placed[] = [];
let counted = 0;
const watchers = new Set<() => void>();

function restack(next: Placed[]) {
  stack = next;
  for (const watcher of watchers) watcher();
}

function watch(watcher: () => void) {
  watchers.add(watcher);
  return () => {
    watchers.delete(watcher);
  };
}

function top(): string | undefined {
  return stack.reduce<Placed | undefined>((best, one) => (best === undefined || one.depth > best.depth || (one.depth === best.depth && one.since > best.since) ? one : best), undefined)?.me;
}

const Depth = createContext(0);

function useTopmost(open: boolean, depth: number): boolean {
  const me = useId();
  useEffect(() => {
    if (!open) return;
    restack([...stack.filter((one) => one.me !== me), { me, depth, since: ++counted }]);
    return () => restack(stack.filter((one) => one.me !== me));
  }, [me, open, depth]);
  return useSyncExternalStore(watch, () => {
    const now = top();
    return now === undefined || now === me;
  });
}

export function Sheet({
  title,
  id,
  mark,
  labels,
  actions,
  tabs,
  breadth = "narrow",
  unsaved,
  waits,
  close,
  children,
}: {
  title: string;
  id?: ReactNode;
  mark?: ReactNode;
  labels?: ReactNode;
  actions?: ReactNode;
  tabs?: ReactNode;
  breadth?: Breadth;
  unsaved?: boolean;
  waits?: { phase: Phase; waiting: ReactNode };
  close: () => void;
  children: ReactNode;
}) {
  const [asking, setAsking] = useState(false);
  const [open, setOpen] = useState(true);
  const shut = () => {
    setOpen(false);
    setTimeout(close, 240);
  };
  const leave = () => (unsaved ? setAsking(true) : shut());
  const depth = useContext(Depth);
  const body = useRef<HTMLDivElement>(null);
  const topmost = useTopmost(open, depth);

  return (
    <ShadcnSheet open={open} onOpenChange={(opened) => !opened && leave()}>
      <SheetPrimitive.Portal>
        <SheetPrimitive.Overlay
          className={`fixed inset-0 z-sheet bg-overlay/50 duration-240 ease-settle data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:animate-in data-[state=open]:fade-in-0 ${topmost ? "" : "opacity-0"}`}
        />
        <SheetPrimitive.Content
          aria-describedby={undefined}
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            (event.currentTarget as HTMLElement | null)?.focus();
          }}
          onInteractOutside={(event) => {
            if (asking || !topmost) event.preventDefault();
          }}
          onEscapeKeyDown={(event) => {
            if (!topmost) event.preventDefault();
          }}
          onFocusOutside={(event) => {
            if (!topmost) event.preventDefault();
          }}
          className={`fixed inset-y-0 right-0 z-sheet [--behind:var(--raised)] flex h-full max-w-[calc(100vw-40px)] flex-col border-l border-raised-border bg-raised text-text shadow-sheet outline-none duration-240 ease-settle data-[state=closed]:animate-out data-[state=closed]:slide-out-to-right data-[state=open]:animate-in data-[state=open]:slide-in-from-right ${
            breadth === "wide" ? "w-wide" : "w-sheet"
          }`}
        >
          <header className={`flex shrink-0 flex-col gap-l bg-raised px-xl pt-l ${tabs ? "" : "border-b border-line pb-l"}`}>
            <div className="flex items-start gap-m">
              <div className="flex min-w-0 flex-1 flex-col gap-xs">
                <div className="flex min-h-control min-w-0 items-center gap-s">
                  <SheetTitle className="truncate text-title! font-strong text-text">{title}</SheetTitle>
                  {mark && <span className={waits?.phase === "quiet" ? "invisible" : undefined}>{mark}</span>}
                </div>
                {id && <div className={`flex min-w-0 text-muted ${waits?.phase === "quiet" ? "invisible" : ""}`}>{id}</div>}
                {labels && <div className="flex min-w-0">{labels}</div>}
              </div>
              {actions && <div className="flex shrink-0 items-center gap-s">{actions}</div>}
              <div className="shrink-0">
                <Button emphasis="quiet" does={leave}>
                  Close
                </Button>
              </div>
            </div>
            {tabs}
          </header>
          <div ref={body} data-fill-root className="min-h-0 flex-1 overflow-y-auto p-xl">
            <Fills top={body}>
              <Depth.Provider value={depth + 1}>
              {waits ? (
                <GivesWay phase={waits.phase} waiting={waits.waiting}>
                  {children}
                </GivesWay>
              ) : (
                children
              )}
            </Depth.Provider>
            </Fills>
          </div>
        </SheetPrimitive.Content>
      </SheetPrimitive.Portal>
      {asking && (
        <Confirm
          asking={{ title: "Leave without saving?", says: "The changes you made in this form have not been saved and will be lost.", confirm: "Leave" }}
          go={async () => {
            setAsking(false);
            shut();
          }}
          cancel={() => setAsking(false)}
        />
      )}
    </ShadcnSheet>
  );
}
