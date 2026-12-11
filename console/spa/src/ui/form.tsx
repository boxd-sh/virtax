import { createContext, useCallback, useContext, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import type { Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Problem } from "@/ui/problem";
import { acted } from "./action";

const Sent = createContext<Failure | undefined>(undefined);

type Wrong = { label: string; says: string };
type Tell = (id: string, at: HTMLElement | null, wrong: Wrong | undefined) => void;
const Fields = createContext<Tell | undefined>(undefined);

/** A number or size field tells the form it is in what it says is wrong with what is typed, so that the form is never sent while it does; the span it gives back marks where the field stands in the form. */
export function useWrongInForm(label: string, says: string | undefined): RefObject<HTMLSpanElement | null> {
  const tell = useContext(Fields);
  const id = useId();
  const at = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    tell?.(id, at.current, says === undefined ? undefined : { label, says });
  }, [tell, id, label, says]);
  useLayoutEffect(() => () => tell?.(id, null, undefined), [tell, id]);
  return at;
}

export function useFormProblem(label: string): string | undefined {
  const failure = useContext(Sent);
  if (!failure) return undefined;
  const named = failure["field"];
  return typeof named === "string" && named.toLowerCase() === label.toLowerCase() ? failure.reason : undefined;
}

export function Form({
  submit,
  does,
  cancel,
  failure,
  ready = true,
  children,
}: {
  submit: string;
  does: () => Promise<void>;
  cancel: () => void;
  failure?: Failure;
  ready?: true | string;
  children: ReactNode;
}) {
  const [sending, setSending] = useState(false);
  const top = useRef<HTMLDivElement>(null);
  const [fields, setFields] = useState<ReadonlyMap<string, { at: HTMLElement; wrong: Wrong }>>(new Map());
  const tell = useCallback<Tell>((id, at, wrong) => {
    setFields((now) => {
      if (!now.has(id) && (!at || !wrong)) return now;
      const next = new Map(now);
      if (at && wrong) next.set(id, { at, wrong });
      else next.delete(id);
      return next;
    });
  }, []);
  const wrong = [...fields.values()].sort((one, other) => (one.at.compareDocumentPosition(other.at) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1))[0]?.wrong;

  useEffect(() => {
    if (failure) top.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [failure]);

  const send = async () => {
    if (sending || ready !== true || wrong) return;
    setSending(true);
    try {
      await does();
      acted();
    } finally {
      setSending(false);
    }
  };

  return (
    <Fields.Provider value={tell}>
    <Sent.Provider value={failure}>
      <form
        noValidate
        className="flex min-h-full flex-col"
        onSubmit={(event) => {
          event.preventDefault();
          void send();
        }}
        onKeyDown={(event) => {
          if (event.key !== "Enter" || event.nativeEvent.isComposing || event.defaultPrevented) return;
          const target = event.target as HTMLElement;
          const oneLine = target instanceof HTMLInputElement && target.type !== "checkbox" && target.type !== "radio";
          if (event.metaKey || event.ctrlKey || oneLine) {
            event.preventDefault();
            void send();
          }
        }}
      >
        <fieldset disabled={sending} className="flex min-w-0 flex-1 flex-col gap-xl">
          {failure && (
            <div ref={top} className="scroll-mt-xl rounded-m bg-danger-soft p-m">
              <Problem of={failure} />
            </div>
          )}
          {children}
        </fieldset>
        <div className="sticky -bottom-xl z-sticky mt-xl -mb-xl flex items-center justify-end gap-s border-t border-line bg-[var(--behind,var(--surface))] py-l">
          <Button emphasis="plain" does={cancel}>
            Cancel
          </Button>
          <Button emphasis="primary" does={send} busy={sending} off={wrong ? `${wrong.label}: ${wrong.says}` : ready === true ? false : ready}>
            {submit}
          </Button>
        </div>
      </form>
    </Sent.Provider>
    </Fields.Provider>
  );
}
