type W = Record<string, any>;

/**
 * Where a follower of the cluster's events goes on after its stream ended or broke. Several events can share one
 * position, the events of one change, and `after` gives only those past it: a follower that went on after the last
 * position it saw would miss what of that position had not come yet. So it asks from the position before, and drops
 * what comes again: what is before the last position, and what it was given already at it, known by what it says and
 * not by its time, which each control node stamps for itself.
 */
export class FollowedAgain {
  #last: number | undefined;
  #given: string[] = [];
  #again: string[] = [];

  /** The `after` to follow with: `from` while nothing has come, else the position before the last one seen. */
  after(from?: number): number | undefined {
    if (this.#last === undefined) return from;
    this.#again = [...this.#given];
    return Math.max(0, this.#last - 1);
  }

  /** Whether `event` is new to the follower, not one it was given already; it counts as given. */
  fresh(event: W): boolean {
    if (event["at"] === undefined || event["at"] === null) return true;
    const at = Number(event["at"]);
    const said = told(event);
    if (this.#last !== undefined && at < this.#last) return false;
    if (this.#last !== undefined && at === this.#last) {
      const found = this.#again.indexOf(said);
      if (found >= 0) {
        this.#again.splice(found, 1);
        return false;
      }
      this.#given.push(said);
      return true;
    }
    this.#last = at;
    this.#given = [said];
    this.#again = [];
    return true;
  }
}

function told(event: W): string {
  const { time: _time, ...rest } = event;
  return JSON.stringify(canonical(rest));
}

function canonical(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(canonical);
  if (value !== null && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value)
        .sort()
        .map((key) => [key, canonical((value as W)[key])]),
    );
  }
  return value;
}
