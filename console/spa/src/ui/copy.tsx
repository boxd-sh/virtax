import { useEffect, useRef, useState } from "react";
import { Check, Copy } from "lucide-react";
import { Button as ShadcnButton } from "@/ui/shadcn/button";
import { Hint } from "./button";

export type Showing = "inline" | "block" | "secret";

export function shortened(value: string): string {
  return value.length > 14 ? `${value.slice(0, 8)}…${value.slice(-4)}` : value;
}

function selectAll(element: HTMLElement) {
  const selection = window.getSelection();
  if (!selection) return;
  const range = document.createRange();
  range.selectNodeContents(element);
  selection.removeAllRanges();
  selection.addRange(range);
}

export function CopyText({ value, showing = "inline", shorten }: { value: string; showing?: Showing; shorten?: boolean }) {
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);

  const copy = async () => {
    await navigator.clipboard.writeText(value);
    setCopied(true);
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 2000);
  };

  const words = copied ? "Copied" : "Copy";
  const button = (
    <Hint says={words}>
      <ShadcnButton
        type="button"
        variant="ghost"
        size="icon-xs"
        aria-label={words}
        onClick={copy}
        className="size-5 shrink-0 rounded-s border-0 text-muted shadow-none transition-[opacity,background-color,color] duration-quick hover:bg-hover hover:text-text focus-visible:ring-[3px] focus-visible:ring-focus dark:hover:bg-hover"
      >
        {copied ? <Check className="size-3.5 text-good" aria-hidden /> : <Copy className="size-3.5" aria-hidden />}
      </ShadcnButton>
    </Hint>
  );

  if (showing === "inline") {
    const shown = shorten ? shortened(value) : value;
    const text = (
      <span className="min-w-0 truncate font-mono text-body text-text" onDoubleClick={(event) => selectAll(event.currentTarget)}>
        {shown}
      </span>
    );
    return (
      <span className="group/copy inline-flex max-w-full min-w-0 items-center gap-xs align-middle">
        {shown === value ? text : <Hint says={<span className="font-mono break-all">{value}</span>}>{text}</Hint>}
        <span className={`inline-flex opacity-0 transition-opacity duration-quick group-focus-within/copy:opacity-100 group-hover/copy:opacity-100 ${copied ? "opacity-100" : ""}`}>
          {button}
        </span>
      </span>
    );
  }

  return (
    <div className={`relative rounded-m bg-sunken py-m pr-xxl pl-m ${showing === "secret" ? "border border-warning" : ""}`}>
      <pre
        className="font-mono text-body break-all whitespace-pre-wrap text-text"
        onDoubleClick={(event) => selectAll(event.currentTarget)}
      >
        {value}
      </pre>
      <div className="absolute top-s right-s">{button}</div>
    </div>
  );
}
