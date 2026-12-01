import { useState } from "react";
import { ListField } from "@/ui/list-field";

export const title = "ListField";

export default function ListFieldPart() {
  const [args, setArgs] = useState(["--port", "8080", "--verbose"]);
  const [names, setNames] = useState<string[]>([]);
  return (
    <div className="grid max-w-[880px] grid-cols-2 gap-xl">
      <ListField label="Arguments" holds={args} set={setArgs} add="Add argument" mono example="--flag" hint="Enter adds one under; pasting several lines makes one of each." />
      <ListField label="Names in DNS" holds={names} set={setNames} add="Add name" optional mono problem={names.some((name) => name.includes(" ")) ? "A name has no spaces" : undefined} />
    </div>
  );
}
