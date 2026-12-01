import { useState } from "react";
import { fail } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Details } from "@/ui/details";
import { useLoading, type Loading } from "@/ui/loading";
import { Problem } from "@/ui/problem";
import { Skeleton } from "@/ui/skeleton";

export const title = "Loading";

type Machine = { name: string; state: string };

function Face({ loading }: { loading: Loading<Machine> }) {
  const shown = useLoading(loading);
  if (shown === undefined) return <div className="h-5" />;
  if (shown.state === "waiting") return <Skeleton shape="line" length="short" />;
  if (shown.state === "failed") return <Problem of={shown.failure} />;
  return <span className="text-body">{`${shown.value.name} is ${shown.value.state}`}</span>;
}

export default function LoadingPart() {
  const [loading, setLoading] = useState<Loading<Machine>>({ state: "ready", value: { name: "web-1", state: "running" } });
  const ask = (after: number, fails = false) => {
    setLoading({ state: "waiting" });
    setTimeout(
      () => setLoading(fails ? { state: "failed", failure: fail("unavailable", "the worker did not answer") } : { state: "ready", value: { name: "web-1", state: "running" } }),
      after,
    );
  };
  return (
    <div className="flex flex-col gap-l">
      <div className="flex flex-wrap gap-s">
        <Button does={() => ask(100)}>Answer in 100 ms</Button>
        <Button does={() => ask(200)}>Answer in 200 ms</Button>
        <Button does={() => ask(1500)}>Answer in 1.5 s</Button>
        <Button does={() => ask(800, true)}>Fail in 800 ms</Button>
      </div>
      <div className="max-w-[480px]">
        <Face loading={loading} />
      </div>
      <div className="flex max-w-[480px] flex-col gap-s">
        <h3 className="text-small text-faint">Details while the thing is coming</h3>
        <Details<Machine> of={undefined} fields={{ Name: (machine) => machine.name, State: (machine) => machine.state, Worker: () => undefined }} />
      </div>
    </div>
  );
}
