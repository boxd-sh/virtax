import { Badge } from "@/ui/shadcn/badge";

export type Tone = "good" | "busy" | "resting" | "warning" | "bad";

export const tones: Record<Tone, string> = {
  good: "bg-good-soft",
  busy: "bg-accent-soft",
  resting: "bg-sunken",
  warning: "bg-warning-soft",
  bad: "bg-danger-soft",
};

const dots: Record<Tone, string> = {
  good: "bg-good",
  busy: "bg-accent animate-breathe",
  resting: "bg-faint",
  warning: "bg-warning",
  bad: "bg-danger",
};

export function StatusMark({ tone, label, toward }: { tone: Tone; label: string; toward?: string }) {
  return (
    <Badge
      variant="secondary"
      className={`h-5 gap-xs rounded-round border-0 px-s py-hair text-small! leading-4 font-medium text-text ${tones[tone]}`}
    >
      <span aria-hidden className={`size-2 shrink-0 rounded-round ${dots[tone]}`} />
      <span>{label}</span>
      {toward && <span className="text-muted">{`→ ${toward}`}</span>}
    </Badge>
  );
}
