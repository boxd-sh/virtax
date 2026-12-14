import type { Does } from "./button";

export type Tone = "note" | "warning";

const looks: Record<Tone, { band: string; leads: string }> = {
  note: { band: "bg-accent-soft", leads: "text-accent" },
  warning: { band: "bg-warning-soft", leads: "text-warning" },
};

export function Banner({ tone = "note", says, leads, go }: { tone?: Tone; says: string; leads: string; go: Does }) {
  return (
    <button
      type="button"
      onClick={() => void go()}
      className={`group flex h-small w-full shrink-0 items-center justify-center gap-xs px-page text-small text-text outline-none focus-visible:ring-[3px] focus-visible:ring-focus focus-visible:ring-inset ${looks[tone].band}`}
    >
      <span className="truncate">{says}</span>
      <span className={`shrink-0 font-medium underline-offset-2 group-hover:underline ${looks[tone].leads}`}>{leads}</span>
    </button>
  );
}
