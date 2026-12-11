import { useLayoutEffect, useRef, useState } from "react";
import { useWrongInForm } from "@/ui/form";
import { TextField } from "@/ui/text-field";

const whole = /^-?\d+$/;

function read(typed: string): number | undefined {
  const trimmed = typed.trim();
  return whole.test(trimmed) ? Number(trimmed) : undefined;
}

function fitting(value: number | undefined, least: number | undefined, most: number | undefined): number | undefined {
  if (value === undefined || (least !== undefined && value < least) || (most !== undefined && value > most)) return undefined;
  return value;
}

export function NumberField({
  label,
  holds,
  set,
  unit,
  least,
  most,
  hint,
  problem,
  optional,
}: {
  label: string;
  holds: number | undefined;
  set: (value: number | undefined) => void;
  unit?: string;
  least?: number;
  most?: number;
  hint?: string;
  problem?: string;
  optional?: boolean;
}) {
  const [typed, setTyped] = useState(holds === undefined ? "" : String(holds));
  const [room, setRoom] = useState(0);
  const unitRef = useRef<HTMLSpanElement>(null);

  if (holds !== undefined && read(typed) !== holds) {
    setTyped(String(holds));
  }

  useLayoutEffect(() => {
    setRoom(unitRef.current ? unitRef.current.offsetWidth : 0);
  }, [unit]);

  const value = read(typed);
  const wrong =
    typed.trim() === ""
      ? undefined
      : value === undefined
        ? "A whole number"
        : least !== undefined && value < least
          ? `At least ${least}`
          : most !== undefined && value > most
            ? `At most ${most}`
            : undefined;

  const change = (next: string) => {
    setTyped(next);
    set(fitting(read(next), least, most));
  };

  const at = useWrongInForm(label, wrong);

  return (
    <>
      <span ref={at} hidden />
      <TextField
      label={label}
      holds={typed}
      set={change}
      hint={hint}
      problem={problem ?? wrong}
      optional={optional}
      mono
      inputStyle={unit ? { paddingRight: room + 16 } : undefined}
      onKeyDown={(event) => {
        if (event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
        event.preventDefault();
        const step = event.key === "ArrowUp" ? 1 : -1;
        change(String((value ?? 0) + step));
      }}
      inside={
        unit && (
          <span ref={unitRef} className="pointer-events-none absolute right-s text-body text-muted">
            {unit}
          </span>
        )
      }
    />
    </>
  );
}
