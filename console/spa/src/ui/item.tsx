import type { ReactNode } from "react";

function absent(value: ReactNode): boolean {
  return value === undefined || value === null || value === false || value === "" || (Array.isArray(value) && value.length === 0);
}

export function Dash() {
  return <span className="text-faint">—</span>;
}

export function Value({ of }: { of: ReactNode }) {
  return absent(of) ? <Dash /> : <>{of}</>;
}

export function Line({ name, children }: { name: string; children: ReactNode }) {
  return (
    <div className="contents">
      <dt className="min-w-0 truncate text-body text-muted">{name}</dt>
      <dd className="min-w-0 text-body break-words text-text">{children}</dd>
    </div>
  );
}

export function Lines({ children }: { children: ReactNode }) {
  return <dl className="grid grid-cols-[160px_minmax(0,1fr)] items-baseline gap-x-l gap-y-s">{children}</dl>;
}

export function Item<Of>({ of, fields }: { of: Of; fields: { readonly [name: string]: (item: Of) => ReactNode } }) {
  return (
    <Lines>
      {Object.entries(fields).map(([name, field]) => (
        <Line key={name} name={name}>
          <Value of={field(of)} />
        </Line>
      ))}
    </Lines>
  );
}

export function Table<Row>({
  of,
  columns,
  empty,
}: {
  of: readonly Row[];
  columns: { readonly [heading: string]: (row: Row) => ReactNode };
  empty?: ReactNode;
}) {
  if (of.length === 0) return <>{empty}</>;
  const headings = Object.keys(columns);
  return (
    <div className="w-full overflow-x-auto">
      <table className="w-full border-collapse text-left">
        <thead>
          <tr className="border-b border-line">
            {headings.map((heading) => (
              <th key={heading} scope="col" className="h-8 px-m text-small font-medium whitespace-nowrap text-muted first:pl-0 last:pr-0">
                {heading}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {of.map((row, index) => (
            <tr key={index} className="border-b border-line last:border-b-0">
              {headings.map((heading) => (
                <td key={heading} className="h-row px-m text-body text-text first:pl-0 last:pr-0">
                  <Value of={columns[heading](row)} />
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
