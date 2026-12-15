import type { Does } from "./button";

export type Tone = "note" | "warning" | "ask";

const looks: Record<Tone, { band: string; says: string; leads: string }> = {
  note: { band: "bg-accent-soft", says: "text-text", leads: "text-accent group-hover:underline" },
  warning: { band: "bg-warning-soft", says: "text-text", leads: "text-warning group-hover:underline" },
  ask: { band: "bg-attention", says: "text-on-attention", leads: "text-on-attention underline" },
};

export function Banner({ tone = "note", says, leads, go }: { tone?: Tone; says: string; leads: string; go: Does }) {
  const look = looks[tone];
  return (
    <button
      type="button"
      data-tone={tone}
      onClick={() => void go()}
      className={`group flex min-h-row w-full shrink-0 flex-wrap items-center justify-center gap-x-xs px-page py-xs text-center text-large font-medium outline-none focus-visible:ring-[3px] focus-visible:ring-focus focus-visible:ring-inset ${look.band} ${look.says}`}
    >
      <span>{says}</span>
      <span className={`font-strong underline-offset-2 ${look.leads}`}>{leads}</span>
    </button>
  );
}
