const units = ["B", "KiB", "MiB", "GiB", "TiB"] as const;

export function bytes(of: number): string {
  let unit = 0;
  let value = of;
  while (unit < units.length - 1 && Math.abs(value) >= 1024) {
    value /= 1024;
    unit += 1;
  }
  const rounded = Math.round(value * 10) / 10;
  return `${Number.isInteger(rounded) ? rounded.toFixed(0) : rounded.toFixed(1)} ${units[unit]}`;
}

export function ByteCount({ of }: { of: number | undefined }) {
  if (of === undefined) return <span className="text-faint">—</span>;
  return <span className="tabular-nums">{bytes(of)}</span>;
}
