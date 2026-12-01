import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Event } from "@/api/types/control";
import { Feed } from "@/ui/feed";
import { EventWords, useEvents } from "../cluster/events";

export function MachineEvents({ machine }: { machine: Placed }) {
  const [following, setFollowing] = useState(true);
  const events = useEvents({ machine: machine.id });
  return (
    <div className="h-full min-h-[320px]">
      <Feed<Event>
        entries={events}
        at={(event) => new Date(event.time)}
        shows={(event) => <EventWords event={event} />}
        stress={(event) => (event.what === "machine-removed" ? "bad" : "plain")}
        following={following}
        follow={setFollowing}
        noun="events"
        empty={{ title: "Nothing has happened yet", says: `Events for ${machine.name ?? "this machine"}, such as starting, stopping and moving, appear here as they happen.` }}
        again={events.again}
      />
    </div>
  );
}
