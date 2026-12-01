import { createContext, useContext, useEffect, useRef, useState, type ReactElement, type ReactNode } from "react";
import { Loader2 } from "lucide-react";
import { cn } from "@/ui/lib/utils";
import { Button as ShadcnButton } from "@/ui/shadcn/button";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/ui/shadcn/tooltip";

export type Does = () => void | Promise<void>;

export type Emphasis = "plain" | "primary" | "danger" | "quiet";

export type Size = "small" | "normal";

export const InDialog = createContext(false);

export function Hint({ says, children }: { says?: ReactNode; children: ReactElement }) {
  if (says === undefined || says === null || says === false || says === "") return children;
  return (
    <TooltipProvider delayDuration={400}>
      <Tooltip>
        <TooltipTrigger asChild>{children}</TooltipTrigger>
        <TooltipContent
          sideOffset={4}
          className="z-menu! max-w-[320px] rounded-m bg-text px-s py-xs text-small text-canvas [&>span>svg]:bg-text [&>span>svg]:fill-text"
        >
          {says}
        </TooltipContent>
      </Tooltip>
    </TooltipProvider>
  );
}

const variants = { plain: "outline", primary: "default", danger: "outline", quiet: "ghost" } as const;

const looks: Record<Emphasis, string> = {
  plain: "border border-line-strong bg-surface text-text shadow-none hover:bg-hover hover:text-text dark:border-line-strong dark:bg-surface dark:hover:bg-hover",
  primary: "border border-transparent bg-accent text-on-accent hover:bg-accent/90",
  danger: "border border-line-strong bg-surface text-danger shadow-none hover:bg-danger-soft hover:text-danger dark:border-line-strong dark:bg-surface dark:hover:bg-danger-soft",
  quiet: "border border-transparent bg-transparent text-muted hover:bg-hover hover:text-text dark:hover:bg-hover",
};

const filledDanger = "border border-transparent bg-danger text-on-accent hover:bg-danger/90 hover:text-on-accent dark:bg-danger dark:hover:bg-danger/90";

export function Button({
  does,
  emphasis = "plain",
  size = "normal",
  off,
  busy,
  children,
}: {
  does: Does;
  emphasis?: Emphasis;
  size?: Size;
  off?: string | false;
  busy?: boolean;
  children: ReactNode;
}) {
  const asking = useContext(InDialog);
  const [pressed, setPressed] = useState(false);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const working = Boolean(busy) || pressed;
  const blocked = Boolean(off);

  const press = async () => {
    if (working || blocked) return;
    const answer = does();
    if (!(answer instanceof Promise)) return;
    setPressed(true);
    try {
      await answer;
    } finally {
      if (here.current) setPressed(false);
    }
  };

  const button = (
    <ShadcnButton
      type="button"
      variant={emphasis === "danger" && asking ? "destructive" : variants[emphasis]}
      size={size === "small" ? "sm" : "default"}
      disabled={blocked}
      aria-busy={working || undefined}
      data-working={working || undefined}
      onClick={press}
      className={cn(
        "gap-xs rounded-m px-m font-sans text-body font-medium transition-[background-color,color,filter,border-color] duration-quick ease-settle active:brightness-90 focus-visible:border-transparent focus-visible:ring-[3px] focus-visible:ring-focus disabled:opacity-50 has-[>svg]:px-m [&_svg:not([class*='size-'])]:size-4",
        size === "small" ? "h-small" : "h-control",
        emphasis === "danger" && asking ? filledDanger : looks[emphasis],
        working && "cursor-progress px-xs has-[>svg]:px-xs",
      )}
    >
      {working && <Loader2 className="size-3 animate-spin" aria-hidden />}
      {children}
    </ShadcnButton>
  );

  if (!blocked) return button;
  return (
    <Hint says={off}>
      <span tabIndex={0} className="inline-flex cursor-not-allowed rounded-m outline-none focus-visible:ring-[3px] focus-visible:ring-focus">
        {button}
      </span>
    </Hint>
  );
}
