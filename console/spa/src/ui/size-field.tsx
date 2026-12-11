import { useState } from "react";
import { SelectField } from "@/ui/select-field";
import { useWrongInForm } from "@/ui/form";
import { TextField } from "@/ui/text-field";

export type Unit = "MiB" | "GiB" | "TiB";

const bytesOf: Record<Unit, number> = { MiB: 1024 ** 2, GiB: 1024 ** 3, TiB: 1024 ** 4 };
const largestFirst: Unit[] = ["TiB", "GiB", "MiB"];

function unitFor(bytes: number | undefined): Unit {
  if (bytes === undefined) return "GiB";
  return largestFirst.find((unit) => bytes % bytesOf[unit] === 0) ?? "MiB";
}

function written(bytes: number, unit: Unit): string {
  return String(Math.round((bytes / bytesOf[unit]) * 1000) / 1000);
}

const number = /^\d+(\.\d+)?$/;

function read(typed: string): number | undefined {
  const trimmed = typed.trim();
  return number.test(trimmed) ? Number(trimmed) : undefined;
}

function bytesFrom(typed: string, unit: Unit): number | undefined {
  const value = read(typed);
  return value === undefined ? undefined : Math.round(value * bytesOf[unit]);
}

export function SizeField({
  label,
  holds,
  set,
  least,
  hint,
  problem,
  optional,
}: {
  label: string;
  holds: number | undefined;
  set: (bytes: number | undefined) => void;
  least?: number;
  hint?: string;
  problem?: string;
  optional?: boolean;
}) {
  const [unit, setUnit] = useState<Unit>(unitFor(holds));
  const [typed, setTyped] = useState(holds === undefined ? "" : written(holds, unitFor(holds)));

  if (holds !== undefined && bytesFrom(typed, unit) !== holds) {
    const next = unitFor(holds);
    setUnit(next);
    setTyped(holds === undefined ? "" : written(holds, next));
  }

  const bytes = bytesFrom(typed, unit);
  const wrong =
    typed.trim() === ""
      ? undefined
      : bytes === undefined
        ? "A number"
        : least !== undefined && bytes < least
          ? `At least ${written(least, unitFor(least))} ${unitFor(least)}`
          : undefined;

  const handed = (text: string, of: Unit) => {
    const given = bytesFrom(text, of);
    return given === undefined || (least !== undefined && given < least) ? undefined : given;
  };
  const at = useWrongInForm(label, wrong);

  return (
    <>
      <span ref={at} hidden />
      <TextField
      label={label}
      holds={typed}
      set={(next) => {
        setTyped(next);
        set(handed(next, unit));
      }}
      hint={hint}
      problem={problem ?? wrong}
      optional={optional}
      mono
      inputClassName="rounded-r-none"
      after={
        <SelectField<Unit>
          label="Unit"
          shape="menu"
          bare
          options={[
            { value: "MiB", label: "MiB" },
            { value: "GiB", label: "GiB" },
            { value: "TiB", label: "TiB" },
          ]}
          chosen={unit}
          choose={(next) => {
            const now = next ?? unit;
            setUnit(now);
            set(handed(typed, now));
          }}
          triggerClassName="-ml-px w-[76px] shrink-0 rounded-l-none font-mono focus-visible:relative focus-visible:z-[1]"
        />
      }
    />
    </>
  );
}
