import { useEffect, useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Line } from "@/api/types/init";
import { Feed } from "@/ui/feed";
import type { Loading } from "@/ui/loading";
import { SelectField } from "@/ui/select-field";
import { api } from "../console";

type From = "recent" | "start";

const kept = 5000;

export function Logs({ machine }: { machine: Placed }) {
  const [from, setFrom] = useState<From>("recent");
  const [following, setFollowing] = useState(true);
  const [lines, setLines] = useState<Loading<Line[]>>({ state: "waiting" });
  const [round, setRound] = useState(0);

  useEffect(() => {
    setLines({ state: "waiting" });
    let gathered: Line[] = [];
    let frame: number | undefined;
    const show = () => {
      frame = undefined;
      setLines({ state: "ready", value: gathered });
    };
    const opened = api.inside.logs({ machine: machine.id, follow: true, tail: from === "recent" ? 1000 : undefined }).open({
      item: (line) => {
        gathered = gathered.length >= kept ? [...gathered.slice(gathered.length - kept + 1), line] : [...gathered, line];
        frame ??= requestAnimationFrame(show);
      },
      end: (ending) => {
        if (frame !== undefined) cancelAnimationFrame(frame);
        frame = undefined;
        setLines(ending.failure ? { state: "failed", failure: ending.failure } : { state: "ready", value: gathered });
      },
    });
    const quiet = window.setTimeout(() => {
      if (frame === undefined && gathered.length === 0) setLines((now) => (now.state === "waiting" ? { state: "ready", value: gathered } : now));
    }, 1500);
    return () => {
      window.clearTimeout(quiet);
      if (frame !== undefined) cancelAnimationFrame(frame);
      opened.close();
    };
  }, [machine.id, from, round]);

  return (
    <div className="flex h-full min-h-[480px] flex-col gap-m">
      <SelectField<From>
        label="Show"
        shape="segments"
        options={[
          { value: "recent", label: "The last 1000 lines" },
          { value: "start", label: "Everything since it started" },
        ]}
        chosen={from}
        choose={(next) => setFrom(next ?? "recent")}
      />
      <div className="min-h-0 flex-1">
        <Feed<Line>
          entries={lines}
          at={(line) => new Date(line.at)}
          shows={(line) => line.line}
          stress={(line) => (line.stream === "errors" ? "warning" : "plain")}
          following={following}
          follow={setFollowing}
          noun="lines"
          empty={{ title: "Nothing written yet", says: `Output from ${machine.id}'s command appears here as it is written. Error output is shown in amber.` }}
          again={() => setRound((now) => now + 1)}
        />
      </div>
    </div>
  );
}
