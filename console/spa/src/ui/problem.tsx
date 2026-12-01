import { details, type Failure } from "@/kit/failure";

function written(value: unknown): string {
  if (value === undefined || value === null) return "—";
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean" || typeof value === "bigint") return String(value);
  if (Array.isArray(value)) return value.map(written).join(", ");
  return JSON.stringify(value);
}

export function Problem({ of }: { of: Failure }) {
  const named = details(of);
  return (
    <div className="flex min-w-0 flex-col gap-xs">
      <p className="text-body text-text">{of.reason}</p>
      {named.length > 0 && (
        <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-s gap-y-hair text-small">
          {named.map(([name, value]) => (
            <div key={name} className="contents">
              <dt className="text-muted">{name}</dt>
              <dd className="font-mono break-all text-text">{written(value)}</dd>
            </div>
          ))}
        </dl>
      )}
    </div>
  );
}
