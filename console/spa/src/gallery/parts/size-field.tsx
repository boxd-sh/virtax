import { useState } from "react";
import { SizeField } from "@/ui/size-field";

export const title = "SizeField";

const gib = 1024 ** 3;

export default function SizeFieldPart() {
  const [memory, setMemory] = useState<number | undefined>(4 * gib);
  const [disk, setDisk] = useState<number | undefined>();
  const [small, setSmall] = useState<number | undefined>(256 * 1024 ** 2);
  return (
    <div className="grid max-w-[880px] grid-cols-3 gap-xl">
      <SizeField label="Memory" holds={memory} set={setMemory} least={512 * 1024 ** 2} hint="At least 512 MiB." />
      <SizeField label="Disk" holds={disk} set={setDisk} optional />
      <SizeField label="Swap" holds={small} set={setSmall} least={gib} />
      <p className="col-span-3 font-mono text-small text-faint">{`bytes: ${memory ?? "—"} · ${disk ?? "—"} · ${small ?? "—"}`}</p>
    </div>
  );
}
