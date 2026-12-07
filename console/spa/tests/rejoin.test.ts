import { describe, expect, test } from "bun:test";
import type { Event } from "@/api/types/control";
import { rejoin } from "@/console/rejoin";

const event = (at: number, machine: string): Event =>
  ({ at, time: "2026-12-07T00:00:00Z", what: "machine-created", machine }) as Event;

describe("a follower cut off asks again from just before its last place", () => {
  const all = [event(3, "a"), event(5, "b"), event(5, "c"), event(5, "d"), event(8, "e")];

  test("cut inside any place, it misses nothing and keeps nothing twice", () => {
    for (let cut = 1; cut <= all.length; cut++) {
      const got = all.slice(0, cut);
      const again = rejoin(got);
      expect(again.after).toBe(got[got.length - 1].at - 1);
      const told = all.filter((one) => one.at > (again.after ?? -1));
      const read = [...got, ...told.filter((one) => !again.drop(one))];
      expect(read).toEqual(all);
    }
  });

  test("with nothing got it starts from now", () => {
    expect(rejoin([]).after).toBeUndefined();
  });

  test("told again from the very start, it drops every older place", () => {
    const got = [event(0, "a"), event(1, "b")];
    const again = rejoin(got);
    expect(again.after).toBe(0);
    const told = [event(0, "a"), event(1, "b"), event(2, "c")];
    expect(told.filter((one) => !again.drop(one))).toEqual([event(2, "c")]);
  });
});
