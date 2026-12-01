import { useEffect, useRef, useState, type ReactNode } from "react";
import { GripVertical } from "lucide-react";
import { cn } from "@/ui/lib/utils";
import { Button } from "@/ui/button";
import { Inline, TextField, labelled } from "@/ui/text-field";

export function Reorderable({
  count,
  move,
  children,
}: {
  count: number;
  move: (from: number, to: number) => void;
  children: (at: number, grip: ReactNode) => ReactNode;
}) {
  const [armed, setArmed] = useState<number | undefined>();
  const [dragged, setDragged] = useState<number | undefined>();
  const [over, setOver] = useState<number | undefined>();
  const end = () => {
    setArmed(undefined);
    setDragged(undefined);
    setOver(undefined);
  };
  return (
    <div className="flex flex-col gap-xs">
      {Array.from({ length: count }, (_, at) => (
        <div
          key={at}
          draggable={armed === at}
          onDragStart={(event) => {
            event.dataTransfer.effectAllowed = "move";
            event.dataTransfer.setData("text/plain", String(at));
            setDragged(at);
          }}
          onDragOver={(event) => {
            if (dragged === undefined) return;
            event.preventDefault();
            setOver(at);
          }}
          onDrop={(event) => {
            event.preventDefault();
            if (dragged !== undefined && dragged !== at) move(dragged, at);
            end();
          }}
          onDragEnd={end}
          className={cn(
            "relative flex min-w-0 items-center gap-xs rounded-m transition-opacity duration-quick",
            dragged === at && "opacity-50",
            over === at && dragged !== at && (dragged !== undefined && dragged < at ? "after:absolute after:inset-x-0 after:-bottom-[3px] after:h-hair after:rounded-round after:bg-accent" : "after:absolute after:inset-x-0 after:-top-[3px] after:h-hair after:rounded-round after:bg-accent"),
          )}
        >
          {children(
            at,
            <span
              aria-hidden
              onPointerDown={() => setArmed(at)}
              onPointerUp={() => setArmed(undefined)}
              className="flex h-control w-4 shrink-0 cursor-grab items-center justify-center text-faint hover:text-muted active:cursor-grabbing"
            >
              <GripVertical className="size-[14px]" />
            </span>,
          )}
        </div>
      ))}
    </div>
  );
}

export function moved<T>(items: T[], from: number, to: number): T[] {
  const next = [...items];
  const [item] = next.splice(from, 1);
  next.splice(to, 0, item as T);
  return next;
}

export function Under({ problem, hint }: { problem?: string; hint?: string }) {
  if (problem === undefined && hint === undefined) return null;
  return <p className={cn("text-small", problem !== undefined ? "text-danger" : "text-faint")}>{problem ?? hint}</p>;
}

export function ListField({
  label,
  holds,
  set,
  add,
  example,
  hint,
  problem,
  optional,
  mono,
}: {
  label: string;
  holds: string[];
  set: (items: string[]) => void;
  add: string;
  example?: string;
  hint?: string;
  problem?: string;
  optional?: boolean;
  mono?: boolean;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [focusAt, setFocusAt] = useState<number | undefined>();

  useEffect(() => {
    if (focusAt === undefined) return;
    box.current?.querySelectorAll<HTMLInputElement>("input")[focusAt]?.focus();
    setFocusAt(undefined);
  }, [focusAt, holds.length]);

  return (
    <div ref={box} className="flex min-w-0 flex-col gap-xs">
      <span className="text-small text-muted">{labelled(label, optional)}</span>
      <Inline.Provider value={true}>
        <Reorderable count={holds.length} move={(from, to) => set(moved(holds, from, to))}>
          {(at, grip) => (
            <>
              {grip}
              <div className="min-w-0 flex-1">
                <TextField
                  label={`${label} ${at + 1}`}
                  holds={holds[at] ?? ""}
                  set={(typed) => set(holds.map((item, here) => (here === at ? typed : item)))}
                  example={example}
                  mono={mono}
                  onKeyDown={(event) => {
                    if (event.key !== "Enter" || event.metaKey || event.ctrlKey || event.nativeEvent.isComposing) return;
                    event.preventDefault();
                    set([...holds.slice(0, at + 1), "", ...holds.slice(at + 1)]);
                    setFocusAt(at + 1);
                  }}
                  onPaste={(event) => {
                    const pasted = event.clipboardData.getData("text");
                    if (!/\r?\n/.test(pasted)) return;
                    event.preventDefault();
                    const lines = pasted.split(/\r?\n/).filter((line, here, all) => line !== "" || here < all.length - 1);
                    const current = holds[at] ?? "";
                    const into = current === "" ? lines : [current, ...lines];
                    set([...holds.slice(0, at), ...into, ...holds.slice(at + 1)]);
                    setFocusAt(at + into.length - 1);
                  }}
                />
              </div>
              <Button emphasis="quiet" size="small" does={() => set(holds.filter((_, here) => here !== at))}>
                Remove
              </Button>
            </>
          )}
        </Reorderable>
      </Inline.Provider>
      <div>
        <Button emphasis="quiet" size="small" does={() => {
          set([...holds, ""]);
          setFocusAt(holds.length);
        }}>
          {add}
        </Button>
      </div>
      <Under problem={problem} hint={hint} />
    </div>
  );
}
