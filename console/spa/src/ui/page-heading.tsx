import type { ReactNode } from "react";

export function PageHeading({ title, says, count, actions }: { title: string; says?: string; count?: number; actions?: ReactNode }) {
  return (
    <header className="mb-xl flex items-start justify-between gap-l">
      <div className="flex min-w-0 flex-col gap-xs">
        <div className="flex items-baseline gap-s">
          <h1 className="truncate text-page font-strong text-text">{title}</h1>
          {count !== undefined && <span className="text-page font-regular text-faint">{count}</span>}
        </div>
        {says && <p className="max-w-[640px] text-body text-muted">{says}</p>}
      </div>
      {actions && <div className="flex shrink-0 items-center gap-s">{actions}</div>}
    </header>
  );
}
