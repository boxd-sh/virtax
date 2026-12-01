import { useState } from "react";
import { FilterBar, nothing, type Narrowing } from "@/ui/filter";

export const title = "FilterBar";

export default function FilterPart() {
  const [narrowing, setNarrowing] = useState<Narrowing>({ words: "", labels: { team: "storage" }, tags: ["edge"] });
  const [plain, setPlain] = useState<Narrowing>(nothing);
  const seen = { labels: { team: ["storage", "web", "data"], env: ["production", "staging"] }, tags: ["edge", "ipv6", "gpu", "spot"] };
  return (
    <div className="flex flex-col gap-l">
      <FilterBar narrowing={plain} set={setPlain} seen={seen} noun="machines" />
      <FilterBar narrowing={narrowing} set={setNarrowing} seen={seen} noun="machines" />
      <p className="font-mono text-small text-faint">{JSON.stringify(narrowing)}</p>
    </div>
  );
}
