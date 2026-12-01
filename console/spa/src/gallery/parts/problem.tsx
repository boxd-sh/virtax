import { fail } from "@/kit/failure";
import { Problem } from "@/ui/problem";

export const title = "Problem";

export default function ProblemPart() {
  return (
    <div className="flex max-w-[480px] flex-col gap-l">
      <Problem of={fail("conflict", "the machine is running", { machine: "web-1", state: "running" })} />
      <Problem of={fail("unavailable", "the worker did not answer")} />
      <Problem of={fail("exhausted", "the pool has no addresses left", { pool: "10.0.0.0/24", used: 254, tried: ["10.0.0.7", "10.0.0.9"] })} />
    </div>
  );
}
