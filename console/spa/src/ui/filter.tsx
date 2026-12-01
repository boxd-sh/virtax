import { useEffect, useRef, useState, type ReactNode } from "react";
import { CheckIcon, ChevronDownIcon, SearchIcon } from "lucide-react";
import { cn } from "@/ui/lib/utils";
import { Command, CommandGroup, CommandInput, CommandItem, CommandList } from "@/ui/shadcn/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/ui/shadcn/popover";
import { Button } from "@/ui/button";
import { Chip } from "@/ui/labels-field";
import { TextField } from "@/ui/text-field";

export type Narrowing = {
  words: string;
  labels: Record<string, string>;
  tags: string[];
};

export const nothing: Narrowing = { words: "", labels: {}, tags: [] };

export function narrows(narrowing: Narrowing): boolean {
  return narrowing.words.trim() !== "" || Object.keys(narrowing.labels).length > 0 || narrowing.tags.length > 0;
}

const menuLine =
  "relative flex cursor-default items-center gap-s rounded-s py-[6px] pr-xl pl-s text-body text-text outline-hidden select-none data-[selected=true]:bg-hover data-[selected=true]:text-text";

function Menu({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          className={cn(
            "inline-flex h-control shrink-0 items-center gap-xs rounded-m border border-line-strong bg-surface pr-s pl-m text-body font-medium text-text outline-none transition-colors duration-quick ease-settle hover:bg-hover focus-visible:ring-[3px] focus-visible:ring-focus",
            open && "bg-hover",
          )}
        >
          {label}
          <ChevronDownIcon className="size-[14px] text-faint" />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" sideOffset={4} className="z-menu w-[260px] rounded-m border border-raised-border bg-raised p-0 text-text shadow-menu">
        <Command className="bg-transparent text-text">
          <CommandInput aria-label={label} className="h-control py-0 text-body placeholder:text-faint" />
          <CommandList className="max-h-[320px] p-xs">{children}</CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

function Tick({ on }: { on: boolean }) {
  return on ? <CheckIcon className="absolute right-s size-[14px] text-text" /> : null;
}

export function FilterBar({
  narrowing,
  set,
  seen,
  noun,
  more,
  moreNarrowed,
}: {
  narrowing: Narrowing;
  set: (next: Narrowing) => void;
  seen: { labels: Record<string, string[]>; tags: string[] };
  noun: string;
  more?: ReactNode;
  moreNarrowed?: boolean;
}) {
  const words = useRef<HTMLInputElement>(null);
  const narrowed = narrows(narrowing) || Boolean(moreNarrowed);

  useEffect(() => {
    const press = (event: KeyboardEvent) => {
      if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (target && (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName) || target.closest(".xterm"))) return;
      event.preventDefault();
      words.current?.focus();
    };
    window.addEventListener("keydown", press);
    return () => window.removeEventListener("keydown", press);
  }, []);

  const toggleLabel = (key: string, value: string) => {
    const labels = { ...narrowing.labels };
    if (labels[key] === value) delete labels[key];
    else labels[key] = value;
    set({ ...narrowing, labels });
  };

  const toggleTag = (tag: string) =>
    set({ ...narrowing, tags: narrowing.tags.includes(tag) ? narrowing.tags.filter((other) => other !== tag) : [...narrowing.tags, tag] });

  return (
    <div className="flex min-w-0 flex-wrap items-center gap-s text-body">
      <div className="w-[240px] shrink-0">
        <TextField
          label={`Find ${noun} by name or id`}
          bare
          holds={narrowing.words}
          set={(typed) => set({ ...narrowing, words: typed })}
          example={`Find ${noun}`}
          inputRef={words}
          inputClassName="pl-[30px]"
          onKeyDown={(event) => {
            if (event.key !== "Escape") return;
            event.preventDefault();
            event.stopPropagation();
            set({ ...narrowing, words: "" });
          }}
          inside={<SearchIcon aria-hidden className="pointer-events-none absolute left-s size-[14px] text-faint" />}
        />
      </div>
      <Menu label="Labels">
        {Object.entries(seen.labels).map(([key, values]) => (
          <CommandGroup key={key} heading={key} className="p-0 **:[[cmdk-group-heading]]:px-s **:[[cmdk-group-heading]]:pt-s **:[[cmdk-group-heading]]:pb-xs **:[[cmdk-group-heading]]:text-small **:[[cmdk-group-heading]]:font-regular **:[[cmdk-group-heading]]:text-muted">
            {values.map((value) => (
              <CommandItem key={value} value={`${key}=${value}`} onSelect={() => toggleLabel(key, value)} className={cn(menuLine, "font-mono text-small")}>
                {value}
                <Tick on={narrowing.labels[key] === value} />
              </CommandItem>
            ))}
          </CommandGroup>
        ))}
      </Menu>
      <Menu label="Tags">
        {seen.tags.map((tag) => (
          <CommandItem key={tag} value={tag} onSelect={() => toggleTag(tag)} className={cn(menuLine, "font-mono text-small")}>
            {tag}
            <Tick on={narrowing.tags.includes(tag)} />
          </CommandItem>
        ))}
      </Menu>
      {more}
      {Object.entries(narrowing.labels).map(([key, value]) => (
        <Chip key={`label ${key}`} remove={() => toggleLabel(key, value)} removeLabel={`Remove ${key}=${value}`}>{`${key}=${value}`}</Chip>
      ))}
      {narrowing.tags.map((tag) => (
        <Chip key={`tag ${tag}`} remove={() => toggleTag(tag)} removeLabel={`Remove ${tag}`}>
          {tag}
        </Chip>
      ))}
      {narrowed && (
        <div className="ml-auto">
          <Button emphasis="quiet" size="small" does={() => set(nothing)}>
            Clear filters
          </Button>
        </div>
      )}
    </div>
  );
}
