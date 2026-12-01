import { useState } from "react";
import { LabelsField } from "@/ui/labels-field";

export const title = "LabelsField";

export default function LabelsFieldPart() {
  const [value, setValue] = useState<{ labels: Record<string, string>; tags: string[] }>({
    labels: { team: "storage", env: "production" },
    tags: ["edge", "ipv6"],
  });
  return (
    <div className="max-w-[520px]">
      <LabelsField labels={value.labels} tags={value.tags} set={setValue} limits={{ labels: 8, key: 63, value: 63, tags: 4, tag: 32 }} />
    </div>
  );
}
