import { memo, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { cn } from "@/ui/lib/utils";
import { ScrollArea } from "@/ui/shadcn/scroll-area";
import { Button } from "@/ui/button";
import { fadeLength, fadesIn, fadesOut } from "@/ui/gives-way";
import { useLoading, type Loading } from "@/ui/loading";
import { Moment } from "@/ui/moment";
import { Problem } from "@/ui/problem";
import { Skeleton } from "@/ui/skeleton";

export type Stress = "plain" | "quiet" | "warning" | "bad";

const kept = 5000;
const near = 4;

const tones: Record<Stress, string> = {
  plain: "text-text",
  quiet: "text-muted",
  warning: "text-warning",
  bad: "text-danger",
};

type Drawn = { at: Date; shows: ReactNode; stress: Stress };

const Line = memo(
  function Line({ entry, draw }: { entry: unknown; draw: (entry: unknown) => Drawn }) {
    const { at, shows, stress } = draw(entry);
    return (
      <li className={cn("grid grid-cols-[auto_minmax(0,1fr)] gap-m px-m py-[1px] hover:bg-hover/60", tones[stress])}>
        <span className="text-faint select-none">
          <Moment at={at} form="clock" />
        </span>
        <span className="break-words whitespace-pre-wrap">{shows}</span>
      </li>
    );
  },
  (before, after) => before.entry === after.entry,
);

export function Feed<Entry>({
  entries,
  at,
  shows,
  stress,
  following,
  follow,
  empty,
  again,
  noun,
}: {
  entries: Loading<Entry[]>;
  at: (entry: Entry) => Date;
  shows: (entry: Entry) => ReactNode;
  stress?: (entry: Entry) => Stress;
  following: boolean;
  follow: (on: boolean) => void;
  empty: { title: string; says: string };
  again: () => void;
  noun: string;
}) {
  const { face, leaving } = useLoading(entries);
  const all = face?.state === "ready" ? face.value : undefined;
  const shown = all ? (all.length > kept ? all.slice(-kept) : all) : [];
  const viewport = useRef<HTMLDivElement>(null);
  const moving = useRef(false);
  const last = useRef<{ entry: Entry | undefined; length: number }>({ entry: undefined, length: 0 });
  const [unseen, setUnseen] = useState(0);
  const draw = (entry: unknown): Drawn => ({ at: at(entry as Entry), shows: shows(entry as Entry), stress: stress?.(entry as Entry) ?? "plain" });

  useEffect(() => {
    const before = last.current;
    const now = all ?? [];
    const tail = now[now.length - 1];
    let added = 0;
    if (before.entry !== undefined && tail !== before.entry) {
      const from = now.lastIndexOf(before.entry);
      added = from < 0 ? Math.max(now.length - before.length, 0) : now.length - 1 - from;
    } else if (before.entry === undefined) {
      added = 0;
    }
    last.current = { entry: tail, length: now.length };
    if (following) setUnseen(0);
    else if (added > 0) setUnseen((count) => count + added);
  }, [all, following]);

  useLayoutEffect(() => {
    if (!following || !viewport.current) return;
    moving.current = true;
    viewport.current.scrollTop = viewport.current.scrollHeight;
    requestAnimationFrame(() => {
      moving.current = false;
    });
  }, [following, shown.length, all]);

  const scrolled = () => {
    const element = viewport.current;
    if (!element || moving.current) return;
    const bottom = element.scrollHeight - element.scrollTop - element.clientHeight <= near;
    if (bottom && !following) follow(true);
    else if (!bottom && following) follow(false);
  };

  const waiting = (className?: string, style?: CSSProperties) => (
    <div aria-hidden className={cn("flex flex-col gap-hair p-m", className)} style={style}>
      {Array.from({ length: 12 }, (_, line) => (
        <Skeleton key={line} shape="line" length={(line + 1) % 4 === 0 ? "short" : "long"} />
      ))}
    </div>
  );

  const shownBody =
    face === undefined || face.state === "waiting" ? (
      waiting(face === undefined ? "invisible" : undefined)
    ) : face.state === "failed" ? (
      <div className="flex h-full min-h-[240px] items-center justify-center p-xl">
        <div className="flex max-w-[400px] flex-col items-center gap-m text-center">
          <h3 className="text-large font-strong text-text">{`The ${noun} could not be loaded. This is usually temporary.`}</h3>
          <div className="text-left">
            <Problem of={face.failure} />
          </div>
          <Button does={again}>Try again</Button>
        </div>
      </div>
    ) : shown.length === 0 ? (
      <div className="flex h-full min-h-[240px] items-center justify-center p-xl">
        <div className="flex max-w-[400px] flex-col items-center gap-xs text-center">
          <h3 className="text-large font-strong text-text">{empty.title}</h3>
          <p className="text-body text-muted">{empty.says}</p>
        </div>
      </div>
    ) : (
      <ol className="flex flex-col py-s font-mono text-small">
        {shown.map((entry, index) => (
          <Line key={index + (all ? all.length - shown.length : 0)} entry={entry} draw={draw} />
        ))}
      </ol>
    );
  const body = leaving ? (
    <div className={cn("h-full", fadesIn)} style={fadeLength}>
      {shownBody}
    </div>
  ) : (
    shownBody
  );

  return (
    <div className="relative flex h-full min-h-0 flex-col overflow-hidden rounded-l bg-sunken">
      <ScrollArea className="h-full min-h-0 flex-1 [&_[data-slot=scroll-area-viewport]>div]:block!" viewportRef={viewport} onViewportScroll={scrolled}>
        {body}
      </ScrollArea>
      {leaving && waiting(cn("absolute inset-x-0 top-0", fadesOut), fadeLength)}
      {!following && face?.state === "ready" && (
        <div className="pointer-events-none absolute inset-x-0 bottom-m flex justify-center">
          <div className="pointer-events-auto rounded-m shadow-floating animate-in fade-in-0 slide-in-from-bottom-2 duration-base ease-settle">
            <Button size="small" does={() => follow(true)}>
              {unseen > 0 ? `${unseen} new · Jump to newest` : "Jump to newest"}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
