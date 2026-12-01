import { useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { AlertDialog as AlertDialogPrimitive } from "radix-ui";
import { AlertDialog, AlertDialogOverlay, AlertDialogPortal } from "@/ui/shadcn/alert-dialog";
import { Button, InDialog } from "./button";
import { useSoleHost } from "./notice";
import { TextField } from "./text-field";

export type Asking = {
  title: string;
  says: ReactNode;
  confirm: string;
  typed?: string;
};

function Dialog({ asking, open, go, cancel }: { asking: Asking; open: boolean; go: () => Promise<void>; cancel: () => void }) {
  const [typing, setTyping] = useState("");
  const box = useRef<HTMLDivElement>(null);
  const ready = asking.typed === undefined || typing === asking.typed;
  const goIfReady = async () => {
    if (ready) await go();
  };

  return (
    <AlertDialog open={open} onOpenChange={(opened) => !opened && cancel()}>
      <AlertDialogPortal>
        <AlertDialogOverlay onClick={cancel} className="z-dialog! bg-overlay duration-160" />
        <AlertDialogPrimitive.Content
          ref={box}
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            box.current?.querySelector<HTMLButtonElement>("[data-cancel] button")?.focus();
          }}
          onKeyDown={(event) => {
            if (event.key !== "Enter" || event.target instanceof HTMLButtonElement || event.target instanceof HTMLInputElement) return;
            event.preventDefault();
            void goIfReady();
          }}
          className="fixed top-1/2 left-1/2 z-dialog flex w-dialog max-w-[calc(100vw-32px)] -translate-x-1/2 -translate-y-1/2 flex-col gap-l rounded-xl border border-raised-border bg-raised p-xl shadow-dialog outline-none duration-160 ease-settle data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=closed]:zoom-out-96 data-[state=open]:animate-in data-[state=open]:fade-in-0 data-[state=open]:zoom-in-96"
        >
          <div className="flex flex-col gap-s">
            <AlertDialogPrimitive.Title className="text-title font-strong text-text">{asking.title}</AlertDialogPrimitive.Title>
            <AlertDialogPrimitive.Description asChild>
              <div className="text-body text-muted">{asking.says}</div>
            </AlertDialogPrimitive.Description>
          </div>
          {asking.typed && (
            <TextField label={`Type ${asking.typed} to confirm`} holds={typing} set={setTyping} submit={goIfReady} mono />
          )}
          <InDialog.Provider value={true}>
            <div className="flex justify-end gap-s pt-xs">
              <span data-cancel className="contents">
                <Button emphasis="plain" does={cancel}>
                  Cancel
                </Button>
              </span>
              <Button emphasis="danger" does={go} off={!ready && "Type the words above first"}>
                {asking.confirm}
              </Button>
            </div>
          </InDialog.Provider>
        </AlertDialogPrimitive.Content>
      </AlertDialogPortal>
    </AlertDialog>
  );
}

export function Confirm({ asking, go, cancel }: { asking: Asking; go: () => Promise<void>; cancel: () => void }) {
  return <Dialog asking={asking} open go={go} cancel={cancel} />;
}

type Pending = { key: number; asking: Asking; open: boolean; answer: (going: boolean) => void };

let pending: Pending | undefined;
let made = 0;
const listeners = new Set<() => void>();

function change(next: Pending | undefined) {
  pending = next;
  for (const listener of listeners) listener();
}

function settle(going: boolean) {
  const now = pending;
  if (!now || !now.open) return;
  now.answer(going);
  change({ ...now, open: false });
  setTimeout(() => {
    if (pending?.key === now.key) change(undefined);
  }, 160);
}

export function confirm(asking: Asking): Promise<boolean> {
  if (pending?.open) pending.answer(false);
  return new Promise((answer) => {
    made += 1;
    change({ key: made, asking, open: true, answer });
  });
}

export function Confirms() {
  const sole = useSoleHost("confirms");
  const now = useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => pending,
  );
  if (!now || !sole) return null;
  return <Dialog key={now.key} asking={now.asking} open={now.open} go={async () => settle(true)} cancel={() => settle(false)} />;
}
