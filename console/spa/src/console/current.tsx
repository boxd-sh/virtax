import type { Event } from "@/api/types/control";
import { failed, type Failure } from "@/kit/failure";
import { Moment } from "@/ui/moment";
import type { Loading } from "@/ui/loading";
import { useCallback, useEffect, useRef, useState } from "react";
import { whenAnswered } from "@/ui/action";
import { matches, type About } from "./about";
import { api } from "./console";

export type { About } from "./about";

export const askAgainEvery = 10;


type Heard = (event: Event) => void;

const hearing = new Set<Heard>();
const kept: Event[] = [];
let following = false;
let last: Event["at"] | undefined;


export function follow(): void {
  if (following) return;
  following = true;
  const open = () => {
    api.cluster.events(last === undefined ? { follow: true } : { after: last, follow: true }).open({
      item: (event) => {
        if (failed(event)) return;
        last = event.at;
        kept.push(event);
        if (kept.length > 5000) kept.shift();
        for (const heard of hearing) heard(event);
      },
      end: () => {
        setTimeout(open, 2000);
      },
    });
  };
  open();
}

export function happened(): readonly Event[] {
  return kept;
}

export function useHeard(heard: Heard): void {
  const latest = useRef(heard);
  latest.current = heard;
  useEffect(() => {
    const one: Heard = (event) => latest.current(event);
    hearing.add(one);
    return () => {
      hearing.delete(one);
    };
  }, []);
}

const nudges = new Set<() => void>();

export function nudge(): void {
  for (const one of nudges) one();
}

export type Kept<T> = Loading<T> & { again: () => void; behind?: Date; lately?: Failure };

export function useKept<Answer>(ask: () => Promise<Answer>, about: readonly About[], keys: readonly unknown[]): Kept<Exclude<Answer, Failure>> {
  type Value = Exclude<Answer, Failure>;
  const [state, setState] = useState<{ loading: Loading<Value>; behind?: Date; last?: Date; lately?: Failure }>({ loading: { state: "waiting" } });
  const asking = useRef(0);
  const askRef = useRef(ask);
  askRef.current = ask;
  const aboutRef = useRef(about);
  aboutRef.current = about;

  const run = useCallback((fresh: boolean) => {
    const number = ++asking.current;
    if (fresh) setState({ loading: { state: "waiting" } });
    else setState((now) => (now.loading.state === "ready" ? { ...now, loading: { ...now.loading, again: true } } : now));
    askRef.current().then(
      (answer) => {
        if (number !== asking.current) return;
        if (failed(answer)) {
          setState((now) =>
            now.loading.state === "ready" && !fresh
              ? { ...now, loading: { ...now.loading, again: false }, behind: now.last ?? new Date(), lately: answer as Failure }
              : { loading: { state: "failed", failure: answer as Failure } },
          );
        } else {
          setState({ loading: { state: "ready", value: answer as Value, again: false }, last: new Date() });
        }
      },
      (error: unknown) => {
        if (number !== asking.current) return;
        setState({ loading: { state: "failed", failure: { failure: "unavailable", reason: String(error) } } });
      },
    );
  }, []);

  useEffect(() => {
    run(true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, keys);

  const pending = useRef<number | undefined>(undefined);
  const lastAsked = useRef(0);
  const soon = useCallback(() => {
    if (pending.current !== undefined) return;
    const wait = Math.max(0, 1000 - (Date.now() - lastAsked.current));
    pending.current = window.setTimeout(() => {
      pending.current = undefined;
      lastAsked.current = Date.now();
      run(false);
    }, wait);
  }, [run]);

  useHeard((event) => {
    if (matches(event, aboutRef.current)) soon();
  });

  useEffect(
    () =>
      whenAnswered(() => {
        window.clearTimeout(pending.current);
        pending.current = undefined;
        lastAsked.current = Date.now();
        run(false);
      }),
    [run],
  );

  useEffect(() => {
    nudges.add(soon);
    return () => {
      nudges.delete(soon);
    };
  }, [soon]);

  const timed = about.length === 0;
  useEffect(() => {
    if (!timed) return;
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") run(false);
    }, askAgainEvery * 1000);
    return () => window.clearInterval(timer);
  }, [timed, run]);

  useEffect(() => () => window.clearTimeout(pending.current), []);

  const again = useCallback(() => run(true), [run]);
  return { ...state.loading, again, behind: state.behind, lately: state.lately } as Kept<Value>;
}

export function settled<T>(wait: () => Promise<T | Failure>): void {
  void wait().then(() => nudge());
}

export function Behind({ since }: { since?: Date }) {
  if (!since) return null;
  return (
    <div className="mb-s text-small text-faint">
      Could not refresh. Showing data from <Moment at={since} form="clock" />
    </div>
  );
}
