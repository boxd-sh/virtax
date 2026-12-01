import { useEffect, useState } from "react";
import { fail } from "@/kit/failure";
import { Feed, type Stress } from "@/ui/feed";
import type { Loading } from "@/ui/loading";

export const title = "Feed";

type Line = { at: Date; says: string; stress: Stress };

const words = [
  "starting machine web-1 on worker-3",
  "disk data-1 attached as /dev/vdb",
  "network default: address 10.0.0.7 given to web-1",
  "health check passed in 12 ms",
  "the image ubuntu-24.04 is already on this worker, nothing to pull",
  "a very long line that keeps going so that it has to wrap onto the next line and show that what wraps is indented under where it started, not under the time",
];

function line(at: number): Line {
  const stress: Stress = at % 11 === 5 ? "bad" : at % 7 === 3 ? "warning" : at % 5 === 0 ? "quiet" : "plain";
  return { at: new Date(Date.now() - (200 - at) * 1500), says: `${words[at % words.length]} (${at})`, stress };
}

function Live({ start }: { start: number }) {
  const [entries, setEntries] = useState<Line[]>(() => Array.from({ length: start }, (_, at) => line(at)));
  const [following, setFollowing] = useState(true);
  useEffect(() => {
    const timer = setInterval(() => setEntries((now) => (now.length >= 400 ? now : [...now, { ...line(now.length), at: new Date() }])), 1500);
    return () => clearInterval(timer);
  }, []);
  return (
    <div className="flex h-[300px] flex-col gap-xs">
      <span className="text-small text-faint">{following ? "following" : "scrolled up"}</span>
      <Feed<Line>
        entries={{ state: "ready", value: entries }}
        at={(entry) => entry.at}
        shows={(entry) => entry.says}
        stress={(entry) => entry.stress}
        following={following}
        follow={setFollowing}
        empty={{ title: "No events yet", says: "Events show here as they happen." }}
        again={() => undefined}
        noun="events"
      />
    </div>
  );
}

function Still({ entries }: { entries: Loading<Line[]> }) {
  return (
    <div className="h-[240px]">
      <Feed<Line>
        entries={entries}
        at={(entry) => entry.at}
        shows={(entry) => entry.says}
        following
        follow={() => undefined}
        empty={{ title: "No lines yet", says: "What the machine writes to its console shows here." }}
        again={() => undefined}
        noun="lines"
      />
    </div>
  );
}

export default function FeedPart() {
  return (
    <div className="grid grid-cols-2 gap-l">
      <Live start={60} />
      <Live start={3} />
      <Still entries={{ state: "waiting" }} />
      <Still entries={{ state: "ready", value: [] }} />
      <Still entries={{ state: "failed", failure: fail("unavailable", "The worker of web-1 does not answer", { worker: "worker-3" }) }} />
    </div>
  );
}
