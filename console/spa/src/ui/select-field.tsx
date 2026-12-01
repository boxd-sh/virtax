import { useId, useLayoutEffect, useRef, useState } from "react";
import { CheckIcon, ChevronDownIcon } from "lucide-react";
import { cn } from "@/ui/lib/utils";
import { Command, CommandInput, CommandItem, CommandList } from "@/ui/shadcn/command";
import { Popover, PopoverContent, PopoverTrigger } from "@/ui/shadcn/popover";
import { RadioGroup, RadioGroupItem } from "@/ui/shadcn/radio-group";
import { Select, SelectContent, SelectItem, SelectTrigger } from "@/ui/shadcn/select";
import { ToggleGroup, ToggleGroupItem } from "@/ui/shadcn/toggle-group";
import { fieldBox, labelled } from "@/ui/text-field";

export type Shape = "menu" | "segments" | "cards";

export type Offered<T> = { value: T; label: string; says?: string; off?: string };

const nothing = "none";

const radixOff = "data-[disabled]:opacity-50";

const menuSurface = "rounded-m border border-raised-border bg-raised p-xs text-text shadow-menu";
const menuLine =
  "relative flex w-full cursor-default items-start gap-s rounded-s py-[6px] pr-xl pl-s text-body outline-hidden select-none focus:bg-hover focus:text-text data-[highlighted]:bg-hover data-[selected=true]:bg-hover data-[selected=true]:text-text data-[disabled=true]:opacity-50";

function Words({ label, says }: { label: string; says?: string }) {
  return (
    <span className="flex min-w-0 flex-col">
      <span className="truncate">{label}</span>
      {says && <span className="text-small text-muted">{says}</span>}
    </span>
  );
}

function Heading({ id, label, htmlFor }: { id?: string; label: string; htmlFor?: string }) {
  return (
    <label id={id} htmlFor={htmlFor} className="text-small text-muted">
      {label}
    </label>
  );
}

function keyOf<T>(options: Offered<T>[], chosen: T | undefined): string {
  if (chosen === undefined) return nothing;
  const at = options.findIndex((option) => option.value === chosen);
  return at < 0 ? nothing : String(at);
}

function valueOf<T>(options: Offered<T>[], key: string): T | undefined {
  return key === nothing ? undefined : options[Number(key)]?.value;
}

export function SelectField<T>({
  label,
  shape,
  options,
  chosen,
  choose,
  hint,
  optional,
  none,
  bare,
  className,
  triggerClassName,
}: {
  label: string;
  shape: Shape;
  options: Offered<T>[];
  chosen: T | undefined;
  choose: (value: T | undefined) => void;
  hint?: string;
  optional?: boolean;
  none?: string;
  bare?: boolean;
  className?: string;
  triggerClassName?: string;
}) {
  const id = useId();
  const named = labelled(label, optional);
  const key = keyOf(options, chosen);
  const pick = (next: string) => choose(valueOf(options, next));

  const control =
    shape === "menu" ? (
      options.length > 8 ? (
        <Found id={id} named={named} options={options} chosen={key} pick={pick} none={none} className={triggerClassName} />
      ) : (
        <Select value={key === nothing && none === undefined ? "" : key} onValueChange={pick}>
          <SelectTrigger id={id} aria-label={bare ? named : undefined} className={cn(fieldBox, "h-control w-full gap-s px-s py-0 text-body data-[size=default]:h-control [&_svg:not([class*='text-'])]:text-faint", triggerClassName)}>
            <span className="truncate">{key === nothing ? (none ?? "") : options[Number(key)]?.label}</span>
          </SelectTrigger>
          <SelectContent position="popper" sideOffset={4} className={cn(menuSurface, "z-menu min-w-(--radix-select-trigger-width)")}>
            {none !== undefined && (
              <SelectItem value={nothing} className={menuLine}>
                {none}
              </SelectItem>
            )}
            {options.map((option, at) => (
              <SelectItem key={at} value={String(at)} disabled={option.off !== undefined} title={option.off} className={cn(menuLine, radixOff, "[&>span:last-child]:items-start")}>
                <Words label={option.label} says={option.says} />
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      )
    ) : shape === "segments" ? (
      <Segments id={id} options={options} chosen={key} pick={pick} none={none} />
    ) : (
      <Cards id={id} options={options} chosen={key} pick={pick} none={none} />
    );

  if (bare) return control;

  return (
    <div className={cn("flex min-w-0 flex-col gap-xs", className)}>
      <Heading id={`${id}-label`} htmlFor={shape === "menu" ? id : undefined} label={named} />
      {control}
      {hint && <p className="text-small text-faint">{hint}</p>}
    </div>
  );
}

function Found<T>({
  id,
  named,
  options,
  chosen,
  pick,
  none,
  className,
}: {
  id: string;
  named: string;
  options: Offered<T>[];
  chosen: string;
  pick: (key: string) => void;
  none?: string;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
  const shown = chosen === nothing ? (none ?? "") : options[Number(chosen)]?.label;
  const line = (key: string, label: string, says?: string, off?: string) => (
    <CommandItem
      key={key}
      value={label}
      disabled={off !== undefined}
      title={off}
      onSelect={() => {
        pick(key);
        setOpen(false);
      }}
      className={menuLine}
    >
      <Words label={label} says={says} />
      {chosen === key && <CheckIcon className="absolute top-[8px] right-s size-[14px] text-text" />}
    </CommandItem>
  );
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          id={id}
          type="button"
          role="combobox"
          aria-expanded={open}
          className={cn(fieldBox, "flex h-control w-full items-center justify-between gap-s px-s text-left", className)}
        >
          <span className="truncate">{shown}</span>
          <ChevronDownIcon className="size-4 shrink-0 text-faint" />
        </button>
      </PopoverTrigger>
      <PopoverContent align="start" sideOffset={4} className={cn(menuSurface, "z-menu w-(--radix-popover-trigger-width) min-w-[200px] p-0")}>
        <Command className="bg-transparent text-text">
          <CommandInput aria-label={named} className="h-control py-0 text-body placeholder:text-faint" />
          <CommandList className="max-h-[288px] p-xs">
            {none !== undefined && line(nothing, none)}
            {options.map((option, at) => line(String(at), option.label, option.says, option.off))}
          </CommandList>
        </Command>
      </PopoverContent>
    </Popover>
  );
}

function Segments<T>({ id, options, chosen, pick, none }: { id: string; options: Offered<T>[]; chosen: string; pick: (key: string) => void; none?: string }) {
  const bar = useRef<HTMLDivElement>(null);
  const [place, setPlace] = useState<{ left: number; width: number } | undefined>();
  const items: { key: string; label: string; off?: string }[] = [
    ...(none !== undefined ? [{ key: nothing, label: none }] : []),
    ...options.map((option, at) => ({ key: String(at), label: option.label, off: option.off })),
  ];

  useLayoutEffect(() => {
    const measure = () => {
      const element = bar.current?.querySelector<HTMLElement>(`[data-key="${chosen}"]`);
      setPlace(element ? { left: element.offsetLeft, width: element.offsetWidth } : undefined);
    };
    measure();
    const watcher = new ResizeObserver(measure);
    if (bar.current) watcher.observe(bar.current);
    return () => watcher.disconnect();
  }, [chosen, items.length]);

  return (
    <ToggleGroup
      ref={bar}
      type="single"
      value={chosen === nothing && none === undefined ? "" : chosen}
      onValueChange={(next) => next !== "" && pick(next)}
      aria-labelledby={`${id}-label`}
      className="relative flex h-control w-fit gap-0 rounded-m bg-sunken p-hair"
    >
      {place && (
        <span
          aria-hidden
          className="absolute top-hair bottom-hair rounded-s border border-raised-border bg-surface shadow-raised transition-[left,width] duration-base ease-settle"
          style={{ left: place.left, width: place.width }}
        />
      )}
      {items.map((item) => (
        <ToggleGroupItem
          key={item.key}
          data-key={item.key}
          value={item.key}
          disabled={item.off !== undefined}
          title={item.off}
          className="relative z-[1] h-full min-w-0 rounded-s bg-transparent px-m text-body font-medium text-muted shadow-none transition-colors duration-quick hover:bg-transparent hover:text-text focus-visible:ring-[3px] focus-visible:ring-focus data-[state=on]:bg-transparent data-[state=on]:text-text data-[spacing=0]:rounded-s data-[spacing=0]:first:rounded-s data-[spacing=0]:last:rounded-s"
        >
          {item.label}
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  );
}

function Cards<T>({ id, options, chosen, pick, none }: { id: string; options: Offered<T>[]; chosen: string; pick: (key: string) => void; none?: string }) {
  const items: { key: string; label: string; says?: string; off?: string }[] = [
    ...(none !== undefined ? [{ key: nothing, label: none }] : []),
    ...options.map((option, at) => ({ key: String(at), label: option.label, says: option.says, off: option.off })),
  ];
  return (
    <RadioGroup
      value={chosen === nothing && none === undefined ? "" : chosen}
      onValueChange={pick}
      aria-labelledby={`${id}-label`}
      className="grid grid-cols-[repeat(auto-fill,minmax(160px,1fr))] gap-s"
    >
      {items.map((item) => {
        const on = item.key === chosen;
        return (
          <label
            key={item.key}
            title={item.off}
            className={cn(
              "relative flex cursor-pointer flex-col gap-hair rounded-l border p-m transition-colors duration-quick ease-settle has-[:focus-visible]:ring-[3px] has-[:focus-visible]:ring-focus",
              on ? "border-accent bg-accent-soft" : "border-line bg-surface hover:border-line-strong",
              item.off !== undefined && "cursor-not-allowed opacity-50",
            )}
          >
            <RadioGroupItem value={item.key} disabled={item.off !== undefined} className="sr-only" />
            <span className="text-body font-medium text-text">{item.label}</span>
            {item.says && <span className="text-small text-muted">{item.says}</span>}
          </label>
        );
      })}
    </RadioGroup>
  );
}
