import { useEffect, useRef, useState, type ReactNode } from "react";
import { Fills } from "./fill";
import { Logo } from "./logo";
import { DropdownMenu, DropdownMenuContent, DropdownMenuTrigger } from "@/ui/shadcn/dropdown-menu";
import { Button, type Does } from "./button";
import { Confirms } from "./confirm";
import { Notices } from "./notice";
import { SelectField } from "./select-field";
import type { Look } from "./tokens";

export type Place = { label: string; current: boolean; go: Does; count?: number };
export type Group = { heading?: string; places: Place[] };

export type Choosing = Look | "system";

const shortcuts: Record<string, (groups: Group[]) => Place | undefined> = {
  m: (groups) => byLabel(groups, "machines"),
  d: (groups) => byLabel(groups, "disks"),
  n: (groups) => byLabel(groups, "networks"),
  p: (groups) => byLabel(groups, "points"),
  c: (groups) => groups.find((group) => group.heading?.toLowerCase() === "cluster")?.places[0] ?? byLabel(groups, "cluster"),
};

function byLabel(groups: Group[], label: string): Place | undefined {
  return groups.flatMap((group) => group.places).find((place) => place.label.toLowerCase() === label);
}

function typing(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  return target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName) || target.closest(".xterm") !== null;
}

function useShortcuts(groups: Group[]) {
  useEffect(() => {
    let armed = 0;
    const press = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey || typing(event.target)) return;
      const key = event.key.toLowerCase();
      if (armed > performance.now()) {
        armed = 0;
        const place = shortcuts[key]?.(groups);
        if (place) {
          event.preventDefault();
          void place.go();
        }
        return;
      }
      if (key === "g") armed = performance.now() + 1000;
    };
    window.addEventListener("keydown", press);
    return () => window.removeEventListener("keydown", press);
  }, [groups]);
}

function useNarrow(): boolean {
  const [narrow, setNarrow] = useState(() => window.matchMedia("(max-width: 959px)").matches);
  useEffect(() => {
    const query = window.matchMedia("(max-width: 959px)");
    const change = () => setNarrow(query.matches);
    query.addEventListener("change", change);
    return () => query.removeEventListener("change", change);
  }, []);
  return narrow;
}

function PlaceLink({ place, chosen }: { place: Place; chosen: () => void }) {
  return (
    <button
      type="button"
      aria-current={place.current ? "page" : undefined}
      onClick={() => {
        chosen();
        void place.go();
      }}
      className={`relative flex h-small w-full items-center gap-s rounded-m px-s text-left text-body transition-colors duration-quick ease-settle outline-none hover:bg-hover focus-visible:ring-[3px] focus-visible:ring-focus ${
        place.current ? "bg-hover font-medium text-text" : "text-muted hover:text-text"
      }`}
    >
      {place.current && <span aria-hidden className="absolute top-xs bottom-xs -left-s w-[2px] rounded-round bg-accent" />}
      <span className="min-w-0 flex-1 truncate">{place.label}</span>
      {place.count !== undefined && <span className="shrink-0 text-small text-faint tabular-nums">{place.count}</span>}
    </button>
  );
}

function Person({
  person,
  look,
  setLook,
  signOut,
}: {
  person: { name?: string; email: string };
  look: Choosing;
  setLook: (look: Choosing) => void;
  signOut: Does;
}) {
  const [menu, setMenu] = useState(false);
  const shown = person.name ?? person.email;
  return (
    <DropdownMenu open={menu} onOpenChange={setMenu}>
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className="flex h-control w-full items-center gap-s rounded-m px-s text-left text-body text-text transition-colors duration-quick outline-none hover:bg-hover focus-visible:ring-[3px] focus-visible:ring-focus data-[state=open]:bg-hover"
        >
          <span aria-hidden className="flex size-5 shrink-0 items-center justify-center rounded-round bg-accent-soft text-tiny font-strong text-accent uppercase">
            {shown.slice(0, 1)}
          </span>
          <span className="min-w-0 flex-1 truncate">{shown}</span>
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        side="top"
        align="start"
        sideOffset={4}
        className="z-menu! flex w-[216px] flex-col gap-m rounded-l border border-raised-border bg-raised p-m text-text shadow-menu duration-160 ease-settle"
      >
        <div className="flex min-w-0 flex-col">
          {person.name && <span className="truncate text-body font-medium text-text">{person.name}</span>}
          <span className="truncate text-small text-muted">{person.email}</span>
        </div>
        <SelectField<Choosing>
          label="Look"
          shape="segments"
          options={[
            { value: "system", label: "System" },
            { value: "light", label: "Light" },
            { value: "dark", label: "Dark" },
          ]}
          chosen={look}
          choose={(next) => setLook(next ?? "system")}
        />
        <div className="-mx-xs -mb-xs border-t border-line pt-xs">
          <Button emphasis="quiet" does={signOut}>
            Sign out
          </Button>
        </div>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function Navigation({
  groups,
  person,
  look,
  setLook,
  signOut,
  chosen,
}: {
  groups: Group[];
  person: { name?: string; email: string };
  look: Choosing;
  setLook: (look: Choosing) => void;
  signOut: Does;
  chosen: () => void;
}) {
  return (
    <nav className="flex h-full w-nav shrink-0 flex-col border-r border-line bg-canvas">
      <div className="flex h-top shrink-0 items-center px-l">
        <button
          type="button"
          aria-label="virtax"
          className="-mx-xs flex rounded-s px-xs outline-none focus-visible:ring-[3px] focus-visible:ring-focus"
          onClick={() => {
            const first = groups[0]?.places[0];
            if (first) {
              void first.go();
              chosen();
            }
          }}
        >
          <Logo form="head" />
        </button>
      </div>
      <div className="flex min-h-0 flex-1 flex-col gap-l overflow-y-auto px-s pb-l">
        {groups.map((group, index) => (
          <div key={group.heading ?? index} className="flex flex-col">
            {group.heading && <h2 className="flex h-small items-center px-s text-tiny font-medium tracking-[0.06em] text-faint uppercase">{group.heading}</h2>}
            <ul className="flex flex-col">
              {group.places.map((place) => (
                <li key={place.label}>
                  <PlaceLink place={place} chosen={chosen} />
                </li>
              ))}
            </ul>
          </div>
        ))}
      </div>
      <div className="shrink-0 border-t border-line p-s">
        <Person person={person} look={look} setLook={setLook} signOut={signOut} />
      </div>
    </nav>
  );
}

export function Frame({
  title,
  groups,
  above,
  top,
  warning,
  person,
  look,
  setLook,
  signOut,
  children,
}: {
  title: string;
  groups: Group[];
  above?: ReactNode;
  top?: ReactNode;
  warning?: { title: string; says: string };
  person: { name?: string; email: string };
  look: Choosing;
  setLook: (look: Choosing) => void;
  signOut: Does;
  children: ReactNode;
}) {
  const narrow = useNarrow();
  const page = useRef<HTMLElement>(null);
  const [unfolded, setUnfolded] = useState(false);
  useShortcuts(groups);

  useEffect(() => {
    document.title = title;
  }, [title]);

  useEffect(() => {
    if (!narrow) setUnfolded(false);
  }, [narrow]);

  useEffect(() => {
    if (!unfolded) return;
    const press = (event: KeyboardEvent) => event.key === "Escape" && setUnfolded(false);
    window.addEventListener("keydown", press);
    return () => window.removeEventListener("keydown", press);
  }, [unfolded]);

  const navigation = (
    <Navigation groups={groups} person={person} look={look} setLook={setLook} signOut={signOut} chosen={() => setUnfolded(false)} />
  );

  return (
    <div className="flex h-full min-h-0 flex-col bg-surface text-text">
      {above}
      <div className="relative flex min-h-0 flex-1">
        {!narrow && navigation}
        {narrow && unfolded && (
          <div className="absolute inset-0 z-sheet">
            <div className="absolute inset-0 bg-overlay/50 animate-in fade-in-0 duration-240" onClick={() => setUnfolded(false)} />
            <div className="relative h-full w-fit shadow-sheet animate-in slide-in-from-left duration-240 ease-settle">{navigation}</div>
          </div>
        )}
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="flex h-top shrink-0 items-center gap-m border-b border-line px-page">
            {narrow && (
              <button
                type="button"
                aria-label="Navigation"
                aria-expanded={unfolded}
                onClick={() => setUnfolded(true)}
                className="-ml-s flex size-control items-center justify-center rounded-m transition-colors duration-quick outline-none hover:bg-hover focus-visible:ring-[3px] focus-visible:ring-focus"
              >
                <Logo form="mark" />
              </button>
            )}
            <div className="ml-auto flex min-w-0 items-center gap-m">{top}</div>
          </div>
          {warning && (
            <div role="alert" className="flex shrink-0 flex-wrap items-baseline gap-x-s gap-y-xs border-b border-line bg-warning-soft px-page py-s text-text">
              <span className="font-medium text-warning">{warning.title}</span>
              <span>{warning.says}</span>
            </div>
          )}
          <main ref={page} data-fill-root className="min-h-0 flex-1 overflow-y-auto">
            <div className="mx-auto w-full max-w-[1440px] px-page pt-xl pb-page">
              <Fills top={page}>{children}</Fills>
            </div>
          </main>
        </div>
      </div>
      <Notices />
      <Confirms />
    </div>
  );
}
