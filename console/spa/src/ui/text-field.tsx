import { createContext, useContext, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import { cn } from "@/ui/lib/utils";
import { Input } from "@/ui/shadcn/input";
import { Label } from "@/ui/shadcn/label";
import { Textarea } from "@/ui/shadcn/textarea";
import { useFormProblem } from "@/ui/form";

export type Does = () => void | Promise<void>;

export type Lines = "one" | "many";

export const Inline = createContext(false);

export const fieldBox =
  "rounded-m border border-line-strong bg-surface text-body text-text shadow-none outline-none transition-[border-color,box-shadow] duration-quick ease-settle placeholder:text-faint focus-visible:border-accent focus-visible:ring-[3px] focus-visible:ring-focus disabled:cursor-not-allowed disabled:opacity-50 dark:bg-surface";

export const fieldWrong = "border-danger focus-visible:border-danger";

export function Labelled({
  label,
  id,
  under,
  wrong,
  children,
  className,
}: {
  label: string;
  id?: string;
  under?: string;
  wrong?: boolean;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("flex min-w-0 flex-col gap-xs", className)}>
      <Label htmlFor={id} className="text-small font-regular leading-[16px] text-muted">
        {label}
      </Label>
      {children}
      {under && <p className={cn("text-small", wrong ? "text-danger" : "text-faint")}>{under}</p>}
    </div>
  );
}

export function labelled(label: string, optional?: boolean) {
  return optional ? `${label} (optional)` : label;
}

export function useQuietProblem(problem: string | undefined) {
  const [quiet, setQuiet] = useState(false);
  return {
    shown: quiet ? undefined : problem,
    typed: () => setQuiet(true),
    settled: () => setQuiet(false),
  };
}

const lineHeight = 20;
const fewest = 3;
const most = 12;
const padding = 12;

export function TextField({
  label,
  holds,
  set,
  submit,
  hint,
  problem,
  example,
  optional,
  mono,
  lines = "one",
  hidden,
  off,
  bare,
  className,
  inputClassName,
  inside,
  after,
  inputStyle,
  onKeyDown,
  onPaste,
  inputRef,
}: {
  label: string;
  holds: string;
  set: (typed: string) => void;
  submit?: Does;
  hint?: string;
  problem?: string;
  example?: string;
  optional?: boolean;
  mono?: boolean;
  lines?: Lines;
  hidden?: boolean;
  off?: boolean;
  bare?: boolean;
  className?: string;
  inputClassName?: string;
  inside?: ReactNode;
  after?: ReactNode;
  inputStyle?: CSSProperties;
  onKeyDown?: (event: React.KeyboardEvent<HTMLInputElement | HTMLTextAreaElement>) => void;
  onPaste?: (event: React.ClipboardEvent<HTMLInputElement | HTMLTextAreaElement>) => void;
  inputRef?: React.Ref<HTMLInputElement>;
}) {
  const id = useId();
  const inline = useContext(Inline);
  const fromForm = useFormProblem(label);
  const { shown, typed, settled } = useQuietProblem(problem ?? fromForm);
  const [showing, setShowing] = useState(false);
  const area = useRef<HTMLTextAreaElement>(null);

  useLayoutEffect(() => {
    const element = area.current;
    if (!element) return;
    element.style.height = "auto";
    const border = element.offsetHeight - element.clientHeight;
    const wanted = Math.min(Math.max(element.scrollHeight, fewest * lineHeight + padding), most * lineHeight + padding);
    element.style.height = `${wanted + border}px`;
  }, [holds, lines]);

  useEffect(() => {
    if (!hidden) setShowing(false);
  }, [hidden]);

  const wrong = shown !== undefined;
  const words = cn(mono ? "font-mono" : "font-sans");
  const change = (typedNow: string) => {
    typed();
    set(typedNow);
  };

  const control =
    lines === "many" ? (
      <Textarea
        ref={area}
        id={id}
        value={holds}
        placeholder={example}
        disabled={off}
        aria-invalid={wrong || undefined}
        onChange={(event) => change(event.target.value)}
        onBlur={settled}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        rows={fewest}
        aria-label={inline || bare ? labelled(label, optional) : undefined}
        className={cn(fieldBox, words, "min-h-0 resize-none overflow-y-auto px-s py-[5px] text-body md:text-body", wrong && fieldWrong, inputClassName)}
      />
    ) : (
      <div className="relative flex min-w-0 items-center">
        <Input
          ref={inputRef}
          id={id}
          type={hidden && !showing ? "password" : "text"}
          value={holds}
          placeholder={example}
          disabled={off}
          autoComplete={hidden ? "off" : undefined}
          spellCheck={mono ? false : undefined}
          aria-label={inline || bare ? labelled(label, optional) : undefined}
          aria-invalid={wrong || undefined}
          style={inputStyle}
          onChange={(event) => change(event.target.value)}
          onBlur={settled}
          onPaste={onPaste}
          onKeyDown={(event) => {
            onKeyDown?.(event);
            if (event.defaultPrevented) return;
            if (event.key === "Enter" && !event.nativeEvent.isComposing) {
              settled();
              if (submit && !(event.metaKey || event.ctrlKey)) {
                event.preventDefault();
                void submit();
              }
            }
          }}
          className={cn(fieldBox, words, "h-control px-s py-0 text-body md:text-body", hidden && "pr-[52px]", wrong && fieldWrong, inputClassName)}
        />
        {hidden && (
          <button
            type="button"
            tabIndex={-1}
            disabled={off}
            onPointerDown={(event) => {
              event.preventDefault();
              setShowing(true);
            }}
            onPointerUp={() => setShowing(false)}
            onPointerLeave={() => setShowing(false)}
            onPointerCancel={() => setShowing(false)}
            className="absolute right-xs h-6 rounded-s px-s text-small font-medium text-muted transition-colors duration-quick hover:bg-hover hover:text-text"
          >
            Show
          </button>
        )}
        {inside}
      </div>
    );

  const whole = after ? (
    <div className="flex min-w-0 items-stretch [&>*:first-child]:flex-1">
      {control}
      {after}
    </div>
  ) : (
    control
  );

  if (bare || inline) return whole;

  return (
    <Labelled label={labelled(label, optional)} id={id} under={shown ?? hint} wrong={wrong} className={className}>
      {whole}
    </Labelled>
  );
}
