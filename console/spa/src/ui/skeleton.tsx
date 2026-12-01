import { useId, useState, type CSSProperties } from "react";
import { cn } from "@/ui/lib/utils";
import { Skeleton as ShadcnSkeleton } from "@/ui/shadcn/skeleton";

export type Shape = "word" | "id" | "line" | "heading" | "mark" | "chips" | "number" | "button" | "box";

const sweep = 1600;

function sweepDelay(): string {
  const now = typeof document.timeline?.currentTime === "number" ? document.timeline.currentTime : performance.now();
  return `-${Math.round(now % sweep)}ms`;
}

function spread(seed: string): number {
  let hash = 0;
  for (const character of seed) hash = (hash * 31 + character.charCodeAt(0)) >>> 0;
  return (hash % 1000) / 1000;
}

function Block({ className, style }: { className: string; style?: CSSProperties }) {
  const [delay] = useState(sweepDelay);
  return (
    <ShadcnSkeleton
      aria-hidden
      style={{
        backgroundImage: "linear-gradient(90deg, transparent 40%, var(--band) 50%, transparent 60%)",
        backgroundSize: "200% 100%",
        backgroundAttachment: "fixed",
        backgroundRepeat: "no-repeat",
        animationDelay: delay,
        ...style,
      }}
      className={cn(
        "animate-shimmer rounded-s bg-shimmer [--band:color-mix(in_srgb,var(--surface)_80%,transparent)] dark:[--band:color-mix(in_srgb,var(--line-strong)_55%,transparent)]",
        className,
      )}
    />
  );
}

export function Skeleton({ shape, length }: { shape: Shape; length?: "short" | "long" }) {
  const seed = spread(useId());
  const wide = (from: number, to: number) => `${Math.round(from + (to - from) * seed)}%`;
  const words = length === "short" ? wide(40, 60) : length === "long" ? wide(65, 90) : wide(40, 90);

  switch (shape) {
    case "word":
    case "line":
      return (
        <span className="flex h-5 w-full min-w-0 items-center">
          <Block className="h-[14px]" style={{ width: shape === "word" && length === undefined ? wide(40, 70) : words }} />
        </span>
      );
    case "id":
      return (
        <span className="inline-flex h-5 items-center">
          <Block className="h-[14px] w-[96px]" />
        </span>
      );
    case "number":
      return (
        <span className="flex h-5 w-full items-center justify-end">
          <Block className="h-[14px] w-[32px]" />
        </span>
      );
    case "chips":
      return (
        <span className="inline-flex h-5 items-center gap-xs">
          <Block className="h-[14px] w-[64px]" />
          <Block className="h-[14px] w-[44px]" />
          {seed > 0.4 && <Block className="h-[14px] w-[52px]" />}
        </span>
      );
    case "heading":
      return <Block className="h-7 w-[200px] max-w-full" />;
    case "mark":
      return (
        <span className="inline-flex h-5 items-center">
          <Block className="h-5 w-[72px] rounded-round" />
        </span>
      );
    case "button":
      return <Block className="h-control w-[88px] rounded-m" />;
    case "box":
      return <Block className="h-full min-h-[120px] w-full rounded-m" />;
  }
}
