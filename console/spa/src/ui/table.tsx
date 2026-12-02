import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode, type RefObject } from "react";
import { getCoreRowModel, getFilteredRowModel, getSortedRowModel, useReactTable, type ColumnDef, type SortingFn } from "@tanstack/react-table";
import { ArrowDownIcon, ArrowUpIcon, Loader2 } from "lucide-react";
import { alike } from "@/ui/lib/alike";
import { cn } from "@/ui/lib/utils";
import { Checkbox } from "@/ui/shadcn/checkbox";
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/ui/shadcn/table";
import { useActing, type Action, type ForEach } from "@/ui/action";
import { Button } from "@/ui/button";
import { EmptyState } from "@/ui/empty";
import { FilterBar, narrows, nothing, type Narrowing } from "@/ui/filter";
import { fadeLength, fadesIn, fadesOut } from "@/ui/gives-way";
import { useFills } from "@/ui/fill";
import { useLoading, type Loading } from "@/ui/loading";

const lines = "[&_td]:border-b [&_td]:border-line [&_tr:last-child_td]:border-b-0 [&_tr]:border-0";
import { ActionMenu } from "@/ui/menu";
import { Problem } from "@/ui/problem";
import { SelectionBar } from "@/ui/selection-bar";
import { Skeleton, type Shape } from "@/ui/skeleton";

export type Column<Row> = {
  heading: string;
  shows: (row: Row) => ReactNode;
  waits: Shape;
  sorts?: (row: Row) => string | number | Date;
  align?: "start" | "end";
  mono?: boolean;
};

export type Order = { by: string; going: "up" | "down" };

export type Empty = {
  title: string;
  says: string;
  first?: { label: string; does: () => void | Promise<void> };
};

type Sortable = string | number | Date;

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

const compare: SortingFn<unknown> = (a, b, columnId) => {
  const x = a.getValue<Sortable>(columnId);
  const y = b.getValue<Sortable>(columnId);
  if (x instanceof Date && y instanceof Date) return x.getTime() - y.getTime();
  if (typeof x === "number" && typeof y === "number") return x - y;
  return collator.compare(String(x), String(y));
};

const control = 'button, a, input, textarea, select, label, [role="checkbox"], [role="menuitem"], [data-slot="button"], [data-slot="dropdown-menu-trigger"]';

function typing(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  return element !== null && (element.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(element.tagName));
}

const rowHeight = 36;
const beyond = 12;
const firstDrawn = 40;

type Drawn = { from: number; to: number };

function drawnFor(count: number, view: { top: number; bottom: number }, tall: number, now: Drawn): Drawn {
  const first = Math.max(0, Math.floor(view.top / tall));
  const last = Math.min(count, Math.ceil(view.bottom / tall));
  if (last <= first) return now.from === 0 && now.to === Math.min(count, firstDrawn) ? now : { from: 0, to: Math.min(count, firstDrawn) };
  const covered = now.from <= Math.max(0, first - 2) && now.to >= Math.min(count, last + 2);
  if (covered && now.to <= count) return now;
  return { from: Math.max(0, first - beyond), to: Math.min(count, last + beyond) };
}

function scrollerOf(element: HTMLElement): HTMLElement | undefined {
  for (let at: HTMLElement | null = element.parentElement; at; at = at.parentElement) {
    if (at.scrollHeight > at.clientHeight && /(auto|scroll)/.test(getComputedStyle(at).overflowY)) return at;
  }
  return undefined;
}

function seenPart(scroller: HTMLElement | undefined): { top: number; bottom: number } {
  const height = window.innerHeight || document.documentElement.clientHeight;
  if (!scroller) return { top: 0, bottom: height };
  const box = scroller.getBoundingClientRect();
  return { top: Math.max(box.top, 0), bottom: Math.min(box.bottom, height) };
}

function fitWidths(table: HTMLElement, columns: number, lead: number, widths: number[]): void {
  const rows = [...table.querySelectorAll<HTMLTableRowElement>("tbody > tr[data-at], tfoot > tr")];
  const first = rows[0]?.cells[lead];
  if (!first) return;
  const style = getComputedStyle(first);
  const padding = parseFloat(style.paddingLeft) + parseFloat(style.paddingRight);
  const inners = rows.flatMap((row) =>
    Array.from({ length: columns }, (_, at) => {
      const inner = row.cells[at + lead]?.firstElementChild;
      return inner instanceof HTMLElement ? [{ inner, at }] : [];
    }).flat(),
  );
  for (const { inner } of inners) inner.style.width = "max-content";
  const measured = inners.map(({ inner, at }) => ({ at, width: inner.getBoundingClientRect().width + padding }));
  for (const { inner } of inners) inner.style.width = "";
  for (const { at, width } of measured) if (width > (widths[at] ?? 0)) widths[at] = width;
  const heads = table.querySelectorAll<HTMLTableCellElement>("thead > tr > th");
  for (let at = 0; at < columns; at++) {
    const head = heads[at + lead];
    const width = widths[at];
    const wanted = width === undefined ? undefined : `${width.toFixed(3)}px`;
    if (head && wanted !== undefined && head.style.minWidth !== wanted) head.style.minWidth = wanted;
  }
}

function useDrawn(body: RefObject<HTMLElement | null>, count: number): { drawn: Drawn; tall: number; reveal: (at: number) => void } {
  const [tall, setTall] = useState(rowHeight);
  const [drawn, setDrawn] = useState<Drawn>(() => ({ from: 0, to: Math.min(count, firstDrawn) }));
  const latest = useRef({ count, tall, drawn });
  latest.current = { count, tall, drawn };

  const scroller = useRef<HTMLElement | undefined>(undefined);
  const measure = useCallback((now: boolean) => {
    const element = body.current;
    if (!element || !element.isConnected) return;
    const { count, tall, drawn } = latest.current;
    if (!now || (scroller.current !== undefined && !scroller.current.contains(element))) scroller.current = scrollerOf(element);
    const seen = seenPart(scroller.current);
    const top = element.getBoundingClientRect().top;
    const next = drawnFor(count, { top: seen.top - top, bottom: seen.bottom - top }, tall, drawn);
    if (next === drawn) return;
    latest.current.drawn = next;
    setDrawn(next);
  }, [body]);

  const drawnAny = drawn.to > drawn.from;
  useLayoutEffect(() => {
    if (!drawnAny) return;
    const row = body.current?.querySelector<HTMLElement>("tr[data-at]");
    const height = row?.getBoundingClientRect().height ?? 0;
    if (height > 0 && Math.abs(height - tall) > 0.5) setTall(height);
  }, [body, drawnAny, tall]);

  useLayoutEffect(() => {
    measure(false);
  }, [measure, count, tall]);

  useEffect(() => {
    const element = body.current;
    if (!element) return;
    const onScroll = (event: Event) => {
      const target = event.target;
      if (target === document || (target instanceof Node && target.contains(element))) measure(true);
    };
    const onResize = () => measure(false);
    document.addEventListener("scroll", onScroll, { capture: true, passive: true });
    window.addEventListener("resize", onResize);
    const watching = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(onResize);
    watching?.observe(element);
    return () => {
      document.removeEventListener("scroll", onScroll, { capture: true });
      window.removeEventListener("resize", onResize);
      watching?.disconnect();
    };
  }, [body, measure]);

  const reveal = useCallback((at: number) => {
    const element = body.current;
    if (!element) return;
    const scroller = scrollerOf(element);
    const seen = seenPart(scroller);
    const head = element.parentElement?.querySelector("thead")?.getBoundingClientRect().height ?? 0;
    const { tall } = latest.current;
    const top = element.getBoundingClientRect().top + at * tall;
    const bottom = top + tall;
    const by = top < seen.top + head ? top - seen.top - head : bottom > seen.bottom ? bottom - seen.bottom : 0;
    if (by === 0) return;
    if (scroller) scroller.scrollTop += by;
    else window.scrollBy(0, by);
  }, [body]);

  return { drawn, tall, reveal };
}

export function DataTable<Row>({
  rows,
  columns,
  id,
  noun,
  order,
  sort,
  open,
  actions,
  each,
  selected,
  select,
  narrowing,
  narrow,
  seen,
  more,
  narrowed: moreNarrowed,
  empty,
  again,
}: {
  rows: Loading<Row[]>;
  columns: Column<Row>[];
  id: (row: Row) => string;
  noun: [string, string];
  order: Order;
  sort: (next: Order) => void;
  open?: (row: Row) => void;
  actions?: (row: Row) => (Action | "line")[];
  each?: ForEach<Row>[];
  selected?: Row[];
  select?: (rows: Row[]) => void;
  narrowing?: Narrowing;
  narrow?: (next: Narrowing) => void;
  seen?: { labels: Record<string, string[]>; tags: string[] };
  more?: ReactNode;
  narrowed?: boolean;
  empty: Empty;
  again: () => void;
}) {
  const { face, leaving } = useLoading(rows);
  const narrowed = (narrowing !== undefined && narrows(narrowing)) || Boolean(moreNarrowed);
  const words = narrowing?.words.trim().toLowerCase() ?? "";
  const selecting = each !== undefined && select !== undefined;
  const chosen = useMemo(() => new Set((selected ?? []).map(id)), [selected, id]);
  const { busy } = useActing();

  const latestColumns = useRef(columns);
  latestColumns.current = columns;
  const shape = columns.map((column) => `${column.heading}\u0000${column.sorts ? "sorts" : ""}`).join("\n");
  const defs = useMemo<ColumnDef<Row>[]>(
    () =>
      latestColumns.current.map((column) => ({
        id: column.heading,
        header: column.heading,
        accessorFn: column.sorts ? (row: Row) => latestColumns.current.find((one) => one.heading === column.heading)?.sorts?.(row) ?? "" : () => "",
        enableSorting: column.sorts !== undefined,
        sortingFn: compare as SortingFn<Row>,
      })),
    [shape],
  );

  const data = useMemo(() => (face?.state === "ready" ? face.value : []), [face]);

  const sortable = columns.some((column) => column.heading === order.by && column.sorts);
  const sorting = useMemo(() => (sortable ? [{ id: order.by, desc: order.going === "down" }] : []), [sortable, order.by, order.going]);

  const table = useReactTable<Row>({
    data,
    columns: defs,
    getRowId: (row) => id(row),
    state: {
      sorting,
      globalFilter: words,
    },
    globalFilterFn: (row, _column, wanted: string) => {
      if (wanted === "") return true;
      const held = [id(row.original), ...columns.flatMap((column) => {
        const value = column.sorts?.(row.original);
        return typeof value === "string" ? [value] : [];
      })];
      return held.some((text) => text.toLowerCase().includes(wanted));
    },
    getColumnCanGlobalFilter: () => true,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    getFilteredRowModel: getFilteredRowModel(),
    manualSorting: false,
    autoResetAll: false,
    enableSortingRemoval: false,
  });

  const shownRows = table.getRowModel().rows;
  const shown = useMemo(() => shownRows.map((row) => row.original), [shownRows]);

  const box = useRef<HTMLDivElement>(null);
  const body = useRef<HTMLTableSectionElement>(null);
  const listing = face?.state === "ready" && shown.length > 0;
  const { drawn: asked, tall, reveal } = useDrawn(body, listing ? shown.length : 0);
  const drawn = { from: Math.min(asked.from, shown.length), to: Math.min(asked.to, shown.length) };
  const pressed = useRef<number | undefined>(undefined);
  const [cursor, setCursor] = useState<number | undefined>();
  const known = useRef<Set<string>>(new Set());
  useEffect(() => {
    known.current = new Set(data.map(id));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data]);

  useEffect(() => {
    if (face?.state !== "ready" || !selected || !select || selected.length === 0) return;
    const byId = new Map(face.value.map((row) => [id(row), row]));
    const kept = selected.flatMap((row) => {
      const now = byId.get(id(row));
      return now === undefined ? [] : [now];
    });
    if (kept.length !== selected.length || kept.some((row, at) => row !== selected[at])) select(kept);
  }, [face, selected, select, id]);

  useEffect(() => {
    if (cursor !== undefined && cursor >= shown.length) setCursor(shown.length === 0 ? undefined : shown.length - 1);
  }, [cursor, shown.length]);

  const toggle = (row: Row, at: number, range: boolean) => {
    if (!selecting) return;
    const on = !chosen.has(id(row));
    const from = range && pressed.current !== undefined ? Math.min(pressed.current, at) : at;
    const to = range && pressed.current !== undefined ? Math.max(pressed.current, at) : at;
    const span = new Set(shown.slice(from, to + 1).map(id));
    const rest = (selected ?? []).filter((other) => !span.has(id(other)));
    select(on ? [...rest, ...shown.slice(from, to + 1)] : rest);
    pressed.current = at;
  };

  const everyOn = shown.length > 0 && shown.every((row) => chosen.has(id(row)));
  const anySelected = chosen.size > 0;
  const root = useRef<HTMLDivElement>(null);
  useFills(root);

  const keys = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (typing(event.target) || face?.state !== "ready" || shown.length === 0) return;
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "a") {
      if (!selecting) return;
      event.preventDefault();
      select(shown);
      return;
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const here = cursor ?? -1;
    const row = cursor !== undefined ? shown[cursor] : undefined;
    if (event.key === "j" || event.key === "ArrowDown") {
      event.preventDefault();
      setCursor(Math.min(here + 1, shown.length - 1));
    } else if (event.key === "k" || event.key === "ArrowUp") {
      event.preventDefault();
      setCursor(Math.max(here - 1, 0));
    } else if (event.key === "Enter" && row !== undefined && open && (event.target as HTMLElement) === box.current) {
      event.preventDefault();
      open(row);
    } else if (event.key === "x" && row !== undefined && cursor !== undefined) {
      event.preventDefault();
      toggle(row, cursor, event.shiftKey);
    }
  };

  useEffect(() => {
    if (cursor !== undefined) reveal(cursor);
  }, [cursor, reveal]);

  const lookKey = columns.map((column) => `${column.align ?? ""} ${column.mono ? "mono" : ""}`).join("\n");
  const looks = useMemo<Look[]>(() => columns.map(({ align, mono }) => ({ align, mono })), [lookKey]);

  const widest = useMemo(() => {
    const found = new Set<Row>();
    for (const column of latestColumns.current) {
      if (!column.sorts) continue;
      let longest = -1;
      let chosen: Row | undefined;
      for (const row of data) {
        const value = column.sorts(row);
        if (value instanceof Date) break;
        const length = String(value).length;
        if (length > longest) {
          longest = length;
          chosen = row;
        }
      }
      if (chosen !== undefined) found.add(chosen);
    }
    return [...found];
  }, [data, shape]);

  const lead = selecting ? 1 : 0;
  const headings = columns.map((column) => column.heading).join("\n");
  const fitted = useRef<{ headings: string; widths: number[] }>({ headings, widths: [] });
  useEffect(() => {
    if (!listing) return;
    const later = window.setTimeout(() => {
      const table = body.current?.parentElement;
      if (!table) return;
      if (fitted.current.headings !== headings) fitted.current = { headings, widths: [] };
      fitWidths(table, columns.length, lead, fitted.current.widths);
    }, 150);
    return () => window.clearTimeout(later);
  }, [drawn.from, drawn.to, data, headings, listing, lead, columns.length]);

  const hands = useRef<Hands>({ press: () => {}, tick: () => {}, does: () => undefined });
  const byKey = useMemo(() => new Map(shown.map((row) => [id(row), row])),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [shown]);
  useLayoutEffect(() => {
    hands.current = {
      press: (key, at, event) => {
        setCursor(at);
        const row = byKey.get(key);
        if (!open || row === undefined || (event.target as HTMLElement).closest(control)) return;
        if (window.getSelection()?.toString()) return;
        open(row);
      },
      tick: (key, at, range) => {
        const row = byKey.get(key);
        if (row !== undefined) toggle(row, at, range);
      },
      does: (key, index, label) => {
        const row = byKey.get(key);
        const action = row === undefined ? undefined : actions?.(row)[index];
        return action === undefined || action === "line" || action.label !== label ? undefined : action.does();
      },
    };
  });

  const trail = actions ? 1 : 0;
  const span = columns.length + lead + trail;
  const cell = "px-m";

  const head = (
    <TableHeader className="sticky top-0 z-sticky bg-[var(--behind,var(--surface))] [&_tr]:border-b-0">
      <TableRow className="border-0 hover:bg-transparent">
        {selecting && (
          <TableHead className="h-small w-[36px] border-b border-line pr-0 pl-m">
            <Checkbox
              aria-label={`Select every ${noun[0]} shown`}
              checked={everyOn}
              disabled={shown.length === 0}
              onCheckedChange={() => select?.(everyOn ? [] : shown)}
              className={cn(box_, shown.length === 0 ? "invisible" : anySelected ? "opacity-100" : "opacity-0 group-hover/table:opacity-100 focus-visible:opacity-100")}
            />
          </TableHead>
        )}
        {table.getHeaderGroups()[0]?.headers.map((header) => {
          const column = columns.find((one) => one.heading === header.id) as Column<Row>;
          const sorted = order.by === column.heading && column.sorts !== undefined;
          const Arrow = sorted && order.going === "down" ? ArrowDownIcon : ArrowUpIcon;
          return (
            <TableHead
              key={header.id}
              aria-sort={sorted ? (order.going === "up" ? "ascending" : "descending") : undefined}
              className={cn("h-small border-b border-line px-m text-small font-medium text-muted", column.align === "end" && "text-right")}
            >
              {column.sorts ? (
                <button
                  type="button"
                  onClick={() => sort({ by: column.heading, going: sorted && order.going === "up" ? "down" : "up" })}
                  className={cn(
                    "group/sort -mx-xs inline-flex h-6 items-center gap-xs rounded-s px-xs outline-none transition-colors duration-quick hover:text-text focus-visible:ring-[3px] focus-visible:ring-focus",
                    column.align === "end" && "flex-row-reverse",
                    sorted && "text-text",
                  )}
                >
                  {column.heading}
                  <Arrow className={cn("size-3 transition-opacity duration-quick", sorted ? "opacity-100" : "opacity-0 group-hover/sort:opacity-60")} />
                </button>
              ) : (
                column.heading
              )}
            </TableHead>
          );
        })}
        {actions && <TableHead className="sticky right-0 h-small w-[44px] border-b border-line bg-[var(--behind,var(--surface))] px-m" />}
      </TableRow>
    </TableHeader>
  );

  const waiting = (hidden: boolean) =>
    Array.from({ length: 8 }, (_, at) => (
      <TableRow key={at} aria-hidden className={cn("h-row border-line hover:bg-transparent", hidden && "invisible")}>
        {selecting && <TableCell className="w-[36px] pr-0 pl-m" />}
        {columns.map((column) => (
          <TableCell key={column.heading} className={cn(cell, "py-0", column.align === "end" && "text-right")}>
            <Skeleton shape={column.waits} length={(at + 1) % 3 === 0 ? "short" : "long"} />
          </TableCell>
        ))}
        {actions && <TableCell className={cell} />}
      </TableRow>
    ));

  const whole = (content: ReactNode) => (
    <TableRow className="border-0 hover:bg-transparent">
      <TableCell colSpan={span} className="p-0 whitespace-normal">
        {content}
      </TableCell>
    </TableRow>
  );

  const rendered =
    face === undefined || face.state === "waiting" ? (
      waiting(face === undefined)
    ) : face.state === "failed" ? (
      whole(
        <div className="flex w-full justify-center px-l pt-page pb-xxl">
          <div className="flex max-w-[400px] flex-col items-center gap-m text-center">
            <h3 className="text-large font-strong text-text">{`The ${noun[1]} could not be loaded. This is usually temporary.`}</h3>
            <div className="text-left">
              <Problem of={face.failure} />
            </div>
            <Button does={again}>Try again</Button>
          </div>
        </div>,
      )
    ) : shown.length === 0 ? (
      whole(
        <EmptyState
          why={narrowed ? "filtered" : "none"}
          noun={noun[1]}
          title={empty.title}
          says={empty.says}
          first={empty.first}
          clear={narrow && (() => narrow(nothing))}
        />,
      )
    ) : (
      <>
        {drawn.from > 0 && <Spacer rows={drawn.from} tall={tall} span={span} />}
        {shownRows.slice(drawn.from, drawn.to).map((tableRow, index) => {
        const at = drawn.from + index;
        const row = tableRow.original;
        const key = id(row);
        return (
          <DataRow
            key={key}
            name={key}
            at={at}
            cells={columns.map((column) => column.shows(row))}
            looks={looks}
            menu={actions?.(row)}
            on={chosen.has(key)}
            working={busy.has(row)}
            here={cursor === at}
            fresh={!known.current.has(key)}
            selecting={selecting}
            anySelected={anySelected}
            opens={open !== undefined}
            hands={hands}
          />
        );
        })}
        {drawn.to < shown.length && <Spacer rows={shown.length - drawn.to} tall={tall} span={span} />}
      </>
    );

  return (
    <div ref={root} data-table-root className="flex min-w-0 flex-col gap-m">
      {narrowing && narrow && seen ? <FilterBar narrowing={narrowing} set={narrow} seen={seen} noun={noun[1]} more={more} moreNarrowed={moreNarrowed} /> : more}
      <div ref={box} tabIndex={0} onKeyDown={keys} onBlur={(event) => !box.current?.contains(event.relatedTarget as Node) && setCursor(undefined)} data-table-box className={cn("group/table min-w-0 overflow-x-auto rounded-s outline-none focus-visible:ring-[3px] focus-visible:ring-focus", anySelected && "[[data-fills]>&]:pb-[calc(var(--spacing-bar)+2*var(--spacing-xl))]")}>
        <div className="grid">
          <table data-slot="table" aria-rowcount={listing ? shown.length + 1 : undefined} className="w-full border-separate border-spacing-0 text-body [grid-area:1/1]">
            {head}
            <TableBody ref={body} className={cn(lines, leaving && fadesIn)} style={leaving ? fadeLength : undefined}>
              {rendered}
            </TableBody>
            {listing && <Widest rows={widest} columns={columns} looks={looks} selecting={selecting} actions={actions !== undefined} />}
          </table>
          {leaving && (
            <table aria-hidden className={cn("w-full border-separate border-spacing-0 text-body [grid-area:1/1] [&_thead]:invisible", fadesOut)} style={fadeLength}>
              {head}
              <TableBody className={lines}>{waiting(false)}</TableBody>
            </table>
          )}
        </div>
      </div>
      {selecting && <SelectionBar selected={selected ?? []} noun={noun} actions={each} clear={() => select([])} keep={select} />}
    </div>
  );
}

type Look = { align?: "start" | "end"; mono?: boolean };

function Spacer({ rows, tall, span }: { rows: number; tall: number; span: number }) {
  return (
    <tr aria-hidden data-spacer style={{ height: rows * tall }}>
      <td colSpan={span} style={{ padding: 0, border: 0 }} />
    </tr>
  );
}

function Widest<Row>({ rows, columns, looks, selecting, actions }: { rows: Row[]; columns: Column<Row>[]; looks: Look[]; selecting: boolean; actions: boolean }) {
  return (
    <tfoot aria-hidden>
      {rows.map((row, index) => (
        <tr key={index} style={{ visibility: "collapse" }}>
          {selecting && <td className="w-[36px] py-0 pr-0 pl-m" />}
          {columns.map((column, at) => (
            <td key={column.heading} className={cn("px-m py-0 whitespace-nowrap text-body", looks[at]?.mono && "font-mono text-small", looks[at]?.align === "end" && "text-right tabular-nums")}>
              <div className="max-w-[360px] truncate">{column.shows(row)}</div>
            </td>
          ))}
          {actions && <td className="w-[44px] pr-s pl-0"><span className="inline-block size-small" /></td>}
        </tr>
      ))}
    </tfoot>
  );
}

type Hands = {
  press: (key: string, at: number, event: MouseEvent) => void;
  tick: (key: string, at: number, range: boolean) => void;
  does: (key: string, index: number, label: string) => Promise<unknown> | undefined;
};

type Line = {
  name: string;
  at: number;
  cells: ReactNode[];
  looks: Look[];
  menu?: (Action | "line")[];
  on: boolean;
  working: boolean;
  here: boolean;
  fresh: boolean;
  selecting: boolean;
  anySelected: boolean;
  opens: boolean;
  hands: RefObject<Hands>;
};

function sameLine(a: Line, b: Line): boolean {
  return (
    a.name === b.name &&
    a.at === b.at &&
    a.on === b.on &&
    a.working === b.working &&
    a.here === b.here &&
    a.selecting === b.selecting &&
    a.anySelected === b.anySelected &&
    a.opens === b.opens &&
    a.looks === b.looks &&
    alike(a.cells, b.cells) &&
    alike(a.menu, b.menu)
  );
}

const DataRow = memo(function DataRow({ name, at, cells, looks, menu, on, working, here, fresh, selecting, anySelected, opens, hands }: Line) {
  const live = menu?.map((action, index) =>
    action === "line" ? action : { ...action, does: () => hands.current.does(name, index, action.label) ?? action.does() },
  );
  return (
    <TableRow
      data-at={at}
      aria-rowindex={at + 2}
      data-state={on ? "selected" : undefined}
      aria-selected={selecting ? on : undefined}
      onClick={(event) => hands.current.press(name, at, event)}
      className={cn(
        "group/row h-row border-line transition-colors duration-quick",
        opens && "cursor-pointer",
        on ? "bg-accent-soft" : "bg-[var(--behind,var(--surface))] hover:bg-hover has-aria-expanded:bg-hover",
        here && !on && "bg-hover",
        here && "shadow-[inset_2px_0_0_var(--accent)]",
        fresh && "animate-in fade-in-0 duration-base ease-settle",
      )}
    >
      {selecting && (
        <TableCell className="w-[36px] py-0 pr-0 pl-m">
          {working ? (
            <span className="flex size-4 items-center justify-center" aria-hidden>
              <Loader2 className="size-[14px] animate-spin text-muted" />
            </span>
          ) : (
            <Checkbox
              aria-label={`Select ${name}`}
              checked={on}
              onClick={(event) => {
                event.preventDefault();
                hands.current.tick(name, at, event.shiftKey);
              }}
              className={cn(box_, anySelected ? "opacity-100" : "opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100")}
            />
          )}
        </TableCell>
      )}
      {cells.map((shown, index) => {
        const look = looks[index];
        return (
          <TableCell
            key={index}
            className={cn("px-m py-0 whitespace-nowrap text-body text-text", look?.mono && "font-mono text-small", look?.align === "end" && "text-right tabular-nums")}
          >
            <div className={cn("max-w-[360px] truncate", look?.align === "end" && "ml-auto")}>{shown}</div>
          </TableCell>
        );
      })}
      {live && (
        <TableCell className="sticky right-0 w-[44px] bg-inherit py-0 pr-s pl-0 text-right">
          <ActionMenu actions={live} />
        </TableCell>
      )}
    </TableRow>
  );
}, sameLine);

const box_ =
  "size-4 rounded-s border-line-strong bg-surface shadow-none transition-opacity duration-quick focus-visible:ring-[3px] focus-visible:ring-focus data-[state=checked]:border-accent data-[state=checked]:bg-accent data-[state=checked]:text-on-accent data-[state=indeterminate]:border-accent data-[state=indeterminate]:bg-accent data-[state=indeterminate]:text-on-accent dark:bg-surface dark:data-[state=checked]:bg-accent";
