import { useState } from "react";
import { NumberField } from "@/ui/number-field";

export const title = "NumberField";

export default function NumberFieldPart() {
  const [processors, setProcessors] = useState<number | undefined>(2);
  const [timeout, setTimeoutValue] = useState<number | undefined>();
  const [port, setPort] = useState<number | undefined>(70000);
  return (
    <div className="grid max-w-[880px] grid-cols-3 gap-xl">
      <NumberField label="Processors" holds={processors} set={setProcessors} unit="processors" least={1} most={64} hint="Up and down arrows add and take 1." />
      <NumberField label="Timeout" holds={timeout} set={setTimeoutValue} unit="seconds" optional />
      <NumberField label="Port" holds={port} set={setPort} least={1} most={65535} />
    </div>
  );
}
