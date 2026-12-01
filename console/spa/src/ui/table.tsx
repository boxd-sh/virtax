import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { flexRender, getCoreRowModel, getFilteredRowModel, getSortedRowModel, useReactTable, type ColumnDef, type SortingFn } from "@tanstack/react-table";
import { ArrowDownIcon, ArrowUpIcon, Loader2 } from "lucide-react";
import { cn } from "@/ui/lib/utils";
import { Checkbox } from "@/ui/shadcn/checkbox";
import { TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/ui/shadcn/table";
import { useActing, type Action, type ForEach } from "@/ui/action";
import { Button } from "@/ui/button";
import { EmptyState } from "@/ui/empty";
import { FilterBar, narrows, nothing, type Narrowing } from "@/ui/filter";
import { useLoading, type Loading } from "@/ui/loading";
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

const compare: SortingFn<unknown> = (a, b, columnId) => {
  const x = a.getValue<Sortable>(columnId);
  const y = b.getValue<Sortable>(columnId);
  if (x instanceof Date && y instanceof Date) return x.getTime() - y.getTime();
  if (typeof x === "number" && typeof y === "number") return x - y;
  return String(x).localeCompare(String(y), undefined, { numeric: true, sensitivity: "base" });
};

const control = 'button, a, input, textarea, select, label, [role="checkbox"], [role="menuitem"], [data-slot="button"], [data-slot="dropdown-menu-trigger"]';

function typing(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  return element !== null && (element.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(element.tagName));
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
  const face = useLoading(rows);
  const narrowed = (narrowing !== undefined && narrows(narrowing)) || Boolean(moreNarrowed);
  const words = narrowing?.words.trim().toLowerCase() ?? "";
  const selecting = each !== undefined && select !== undefined;
  const chosen = useMemo(() => new Set((selected ?? []).map(id)), [selected, id]);
  const { busy } = useActing();

  const defs = useMemo<ColumnDef<Row>[]>(
    () =>
      columns.map((column) => ({
        id: column.heading,
        header: column.heading,
        accessorFn: column.sorts ?? (() => ""),
        enableSorting: column.sorts !== undefined,
        sortingFn: compare as SortingFn<Row>,
        cell: ({ row }) => column.shows(row.original),
      })),
    [columns],
  );

  const data = useMemo(() => (face?.state === "ready" ? face.value : []), [face]);

  const table = useReactTable<Row>({
    data,
    columns: defs,
    getRowId: (row) => id(row),
    state: {
      sorting: columns.some((column) => column.heading === order.by && column.sorts) ? [{ id: order.by, desc: order.going === "down" }] : [],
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
    enableSortingRemoval: false,
  });

  const shownRows = table.getRowModel().rows;
  const shown = useMemo(() => shownRows.map((row) => row.original), [shownRows]);

  const box = useRef<HTMLDivElement>(null);
  const pressed = useRef<number | undefined>(undefined);
  const [cursor, setCursor] = useState<number | undefined>();
  const known = useRef<Set<string>>(new Set());
  useEffect(() => {
    known.current = new Set(data.map(id));
  }, [data, id]);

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
    if (cursor === undefined) return;
    box.current?.querySelector<HTMLElement>(`[data-at="${cursor}"]`)?.scrollIntoView({ block: "nearest" });
  }, [cursor]);

  const lead = selecting ? 1 : 0;
  const trail = actions ? 1 : 0;
  const span = columns.length + lead + trail;
  const cell = "px-m";

  const head = (
    <TableHeader className="sticky top-0 z-sticky bg-surface [&_tr]:border-b-0">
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
                  {flexRender(header.column.columnDef.header, header.getContext())}
                  <Arrow className={cn("size-3 transition-opacity duration-quick", sorted ? "opacity-100" : "opacity-0 group-hover/sort:opacity-60")} />
                </button>
              ) : (
                flexRender(header.column.columnDef.header, header.getContext())
              )}
            </TableHead>
          );
        })}
        {actions && <TableHead className="h-small w-[44px] border-b border-line px-m" />}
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

  const body =
    face === undefined || face.state === "waiting" ? (
      waiting(face === undefined)
    ) : face.state === "failed" ? (
      whole(
        <div className="flex w-full justify-center px-l pt-page pb-xxl">
          <div className="flex max-w-[400px] flex-col items-center gap-m text-center">
            <h3 className="text-large font-strong text-text">{`The ${noun[1]} could not be loaded`}</h3>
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
      shownRows.map((tableRow, at) => {
        const row = tableRow.original;
        const key = id(row);
        const on = chosen.has(key);
        const working = busy.has(row);
        return (
          <TableRow
            key={key}
            data-at={at}
            data-state={on ? "selected" : undefined}
            aria-selected={selecting ? on : undefined}
            onClick={(event) => {
              setCursor(at);
              if (!open || (event.target as HTMLElement).closest(control)) return;
              if (window.getSelection()?.toString()) return;
              open(row);
            }}
            className={cn(
              "group/row h-row border-line transition-colors duration-quick",
              open && "cursor-pointer",
              on ? "bg-accent-soft hover:bg-accent-soft data-[state=selected]:bg-accent-soft" : "hover:bg-hover",
              cursor === at && !on && "bg-hover",
              cursor === at && "shadow-[inset_2px_0_0_var(--accent)]",
              !known.current.has(key) && "animate-in fade-in-0 duration-base ease-settle",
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
                    aria-label={`Select ${key}`}
                    checked={on}
                    onClick={(event) => {
                      event.preventDefault();
                      toggle(row, at, event.shiftKey);
                    }}
                    className={cn(box_, anySelected ? "opacity-100" : "opacity-0 group-hover/row:opacity-100 focus-visible:opacity-100")}
                  />
                )}
              </TableCell>
            )}
            {tableRow.getVisibleCells().map((tableCell) => {
              const column = columns.find((one) => one.heading === tableCell.column.id) as Column<Row>;
              return (
                <TableCell
                  key={tableCell.id}
                  className={cn(cell, "max-w-[480px] truncate py-0 text-body text-text", column.mono && "font-mono text-small", column.align === "end" && "text-right tabular-nums")}
                >
                  {flexRender(tableCell.column.columnDef.cell, tableCell.getContext())}
                </TableCell>
              );
            })}
            {actions && (
              <TableCell className="w-[44px] py-0 pr-s pl-0 text-right">
                <ActionMenu actions={actions(row)} />
              </TableCell>
            )}
          </TableRow>
        );
      })
    );

  return (
    <div className="flex min-w-0 flex-col gap-m">
      {narrowing && narrow && seen ? <FilterBar narrowing={narrowing} set={narrow} seen={seen} noun={noun[1]} more={more} moreNarrowed={moreNarrowed} /> : more}
      <div ref={box} tabIndex={0} onKeyDown={keys} onBlur={(event) => !box.current?.contains(event.relatedTarget as Node) && setCursor(undefined)} className="group/table min-w-0 rounded-s outline-none focus-visible:ring-[3px] focus-visible:ring-focus">
        <table data-slot="table" className="w-full table-fixed border-separate border-spacing-0 text-body">
          {head}
          <TableBody className="[&_td]:border-b [&_td]:border-line [&_tr:last-child_td]:border-b-0 [&_tr]:border-0">{body}</TableBody>
        </table>
      </div>
      {selecting && <SelectionBar selected={selected ?? []} noun={noun} actions={each} clear={() => select([])} keep={select} />}
    </div>
  );
}

const box_ =
  "size-4 rounded-s border-line-strong bg-surface shadow-none transition-opacity duration-quick focus-visible:ring-[3px] focus-visible:ring-focus data-[state=checked]:border-accent data-[state=checked]:bg-accent data-[state=checked]:text-on-accent data-[state=indeterminate]:border-accent data-[state=indeterminate]:bg-accent data-[state=indeterminate]:text-on-accent dark:bg-surface dark:data-[state=checked]:bg-accent";
