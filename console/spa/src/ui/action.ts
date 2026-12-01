import { useSyncExternalStore } from "react";
import { fail, failed, type Failure } from "@/kit/failure";
import type { Emphasis } from "./button";
import { confirm, type Asking } from "./confirm";
import { tell } from "./notice";

export type Action = {
  label: string;
  does: () => Promise<unknown>;
  emphasis?: Emphasis;
  asks?: Asking;
  done?: string;
  off?: string;
};

export type ForEach<Row> = {
  label: string;
  each: (row: Row) => Promise<unknown>;
  takes?: (row: Row) => boolean;
  emphasis?: Emphasis;
  asks?: (count: number) => Asking;
  done: (count: number) => string;
};

export type Acting = {
  working?: { done: number; of: number };
  busy: ReadonlySet<unknown>;
};

const most = 8;

let acting: Acting = { busy: new Set() };
const listeners = new Set<() => void>();

function change(next: Acting) {
  acting = next;
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function useActing(): Acting {
  return useSyncExternalStore(subscribe, () => acting);
}

async function answerOf(work: () => Promise<unknown>): Promise<unknown> {
  try {
    return await work();
  } catch (error) {
    return fail("unavailable", error instanceof Error ? error.message : String(error));
  }
}

export async function act(action: Action): Promise<void> {
  if (action.off !== undefined) return;
  const going = action.asks ? await confirm(action.asks) : true;
  if (!going) return;
  const answer = await answerOf(action.does);
  if (failed(answer)) {
    tell({ tone: "failed", says: `${action.label} did not work`, failures: [answer as Failure] });
    return;
  }
  if (action.done !== undefined) tell({ tone: "done", says: action.done });
}

export async function actOnEach<Row>(action: ForEach<Row>, rows: Row[]): Promise<{ worked: Row[]; failed: Row[] }> {
  const taken = action.takes ? rows.filter(action.takes) : rows;
  if (taken.length === 0) return { worked: [], failed: [] };
  const going = action.asks ? await confirm(action.asks(taken.length)) : true;
  if (!going) return { worked: [], failed: [] };

  const answers: unknown[] = new Array(taken.length);
  let done = 0;
  let next = 0;
  change({ working: { done, of: taken.length }, busy: new Set(acting.busy) });

  const worker = async () => {
    while (next < taken.length) {
      const index = next++;
      const row = taken[index];
      change({ ...acting, busy: new Set([...acting.busy, row]) });
      answers[index] = await answerOf(() => action.each(row));
      done += 1;
      const busy = new Set(acting.busy);
      busy.delete(row);
      change({ working: { done, of: taken.length }, busy });
    }
  };
  await Promise.all(Array.from({ length: Math.min(most, taken.length) }, worker));
  change({ busy: acting.busy });

  const worked = taken.filter((_, index) => !failed(answers[index]));
  const missed = taken.filter((_, index) => failed(answers[index]));
  const failures = answers.filter((answer): answer is Failure => failed(answer));

  if (failures.length === 0) tell({ tone: "done", says: action.done(taken.length) });
  else if (failures.length === taken.length) tell({ tone: "failed", says: `${action.label} did not work for any of them`, failures });
  else tell({ tone: "partly", says: `${action.done(taken.length - failures.length)}; ${failures.length} did not work`, failures });

  return { worked, failed: missed };
}
