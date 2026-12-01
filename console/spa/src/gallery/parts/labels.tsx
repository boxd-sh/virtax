import { Labels } from "@/ui/labels";

export const title = "Labels";

const labels = { env: "prod", team: "web", region: "fra", tier: "frontend", owner: "laurentiu" };
const tags = ["public", "edge", "canary"];

export default function LabelsPart() {
  return (
    <div className="flex flex-col gap-l">
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">On one line, the rest under +N</h3>
        <div className="w-[280px] rounded-s border border-dashed border-line p-xs">
          <Labels labels={labels} tags={tags} />
        </div>
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">All of them</h3>
        <div className="w-[280px] rounded-s border border-dashed border-line p-xs">
          <Labels labels={labels} tags={tags} fit="all" />
        </div>
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">A few, and none</h3>
        <Labels labels={{ env: "dev" }} tags={["scratch"]} />
        <Labels />
      </div>
    </div>
  );
}
