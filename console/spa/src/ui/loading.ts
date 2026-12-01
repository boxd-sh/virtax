import { useEffect, useRef, useState } from "react";
import type { Failure } from "@/kit/failure";

export type Loading<T> =
  | { state: "waiting" }
  | { state: "failed"; failure: Failure }
  | { state: "ready"; value: T; again?: boolean };

export const quiet = 150;
export const least = 300;

export function useLoading<T>(loading: Loading<T>): Loading<T> | undefined {
  const [shown, setShown] = useState<Loading<T> | undefined>(loading.state === "waiting" ? undefined : loading);
  const since = useRef<number | undefined>(undefined);
  const answer = loading.state === "ready" ? loading.value : loading.state === "failed" ? loading.failure : undefined;
  const again = loading.state === "ready" ? loading.again : undefined;

  useEffect(() => {
    if (loading.state === "waiting") {
      if (shown?.state === "waiting") return;
      const timer = setTimeout(() => {
        since.current = performance.now();
        setShown({ state: "waiting" });
      }, quiet);
      return () => clearTimeout(timer);
    }
    if (shown?.state === "waiting" && since.current !== undefined) {
      const left = least - (performance.now() - since.current);
      if (left > 0) {
        const timer = setTimeout(() => {
          since.current = undefined;
          setShown(loading);
        }, left);
        return () => clearTimeout(timer);
      }
    }
    since.current = undefined;
    setShown(loading);
  }, [loading.state, answer, again]);

  return shown;
}
