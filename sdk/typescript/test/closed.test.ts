import { expect, test } from "bun:test";
// @ts-expect-error: a plain module of the tests, shared with node.mjs
import { afterClose, modes } from "./closed/closed.mjs";

// A closed client holds nothing open: not a connection still being made to an address that never answers (dropped,
// not refused), whether the leader's own or the API's, nor a call under way. Each process ends within two seconds of
// its client's close, where it went on for over two minutes before.
test("a closed client holds nothing open, in bun, whatever it was still trying to reach", async () => {
  const got = (await afterClose(process.execPath)) as Record<string, { code: number; after: number }>;
  for (const mode of modes) {
    expect(got[mode]?.code, mode).toBe(0);
    expect(got[mode]!.after, mode).toBeLessThan(2_000);
  }
}, 120_000);
