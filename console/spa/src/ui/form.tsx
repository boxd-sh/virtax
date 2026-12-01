import { createContext, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import type { Failure } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Problem } from "@/ui/problem";

const Sent = createContext<Failure | undefined>(undefined);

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

  useEffect(() => {
    if (failure) top.current?.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }, [failure]);

  const send = async () => {
    if (sending || ready !== true) return;
    setSending(true);
    try {
      await does();
    } finally {
      setSending(false);
    }
  };

  return (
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
        <div className="sticky bottom-0 z-sticky mt-xl flex items-center justify-end gap-s border-t border-line bg-surface py-m">
          <Button emphasis="plain" does={cancel}>
            Cancel
          </Button>
          <Button emphasis="primary" does={send} busy={sending} off={ready === true ? false : ready}>
            {submit}
          </Button>
        </div>
      </form>
    </Sent.Provider>
  );
}
