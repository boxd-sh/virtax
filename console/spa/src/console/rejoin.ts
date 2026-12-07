import type { Event } from "@/api/types/control";

/**
 * How a follower of the cluster's events that was cut off asks again, by the
 * cluster's rule: from just before the place of the last event it got, so it
 * is told that place's events again; and which of what comes it drops: what
 * it already has of that place, and anything older. One place can have
 * several events, so asking from the last place itself could miss some.
 */
export function rejoin(got: readonly Event[]): { after?: number; drop: (event: Event) => boolean } {
  const last = got[got.length - 1];
  if (last === undefined) return { drop: () => false };
  let had = 0;
  for (let at = got.length - 1; at >= 0 && got[at].at === last.at; at--) had++;
  return {
    after: Math.max(last.at - 1, 0),
    drop: (event) => {
      if (event.at < last.at) return true;
      if (event.at === last.at && had > 0) {
        had--;
        return true;
      }
      return false;
    },
  };
}
