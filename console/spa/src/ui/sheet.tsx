import { useState, type ReactNode } from "react";
import { Dialog as SheetPrimitive } from "radix-ui";
import { Sheet as ShadcnSheet, SheetTitle } from "@/ui/shadcn/sheet";
import { Button } from "./button";
import { Confirm } from "./confirm";

export type Breadth = "narrow" | "wide";

export function Sheet({
  title,
  id,
  mark,
  labels,
  actions,
  tabs,
  breadth = "narrow",
  unsaved,
  close,
  children,
}: {
  title: string;
  id?: ReactNode;
  mark?: ReactNode;
  labels?: ReactNode;
  actions?: ReactNode;
  tabs?: ReactNode;
  breadth?: Breadth;
  unsaved?: boolean;
  close: () => void;
  children: ReactNode;
}) {
  const [asking, setAsking] = useState(false);
  const [open, setOpen] = useState(true);
  const shut = () => {
    setOpen(false);
    setTimeout(close, 240);
  };
  const leave = () => (unsaved ? setAsking(true) : shut());

  return (
    <ShadcnSheet open={open} onOpenChange={(opened) => !opened && leave()}>
      <SheetPrimitive.Portal>
        <SheetPrimitive.Overlay className="fixed inset-0 z-sheet bg-overlay/50 duration-240 ease-settle data-[state=closed]:animate-out data-[state=closed]:fade-out-0 data-[state=open]:animate-in data-[state=open]:fade-in-0" />
        <SheetPrimitive.Content
          aria-describedby={undefined}
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            (event.currentTarget as HTMLElement | null)?.focus();
          }}
          onInteractOutside={(event) => {
            if (asking) event.preventDefault();
          }}
          className={`fixed inset-y-0 right-0 z-sheet flex h-full max-w-[calc(100vw-40px)] flex-col border-l border-raised-border bg-raised text-text shadow-sheet outline-none duration-240 ease-settle data-[state=closed]:animate-out data-[state=closed]:slide-out-to-right data-[state=open]:animate-in data-[state=open]:slide-in-from-right ${
            breadth === "wide" ? "w-wide" : "w-sheet"
          }`}
        >
          <header className={`flex shrink-0 flex-col gap-l bg-raised px-xl pt-l ${tabs ? "" : "border-b border-line pb-l"}`}>
            <div className="flex items-start gap-m">
              <div className="flex min-w-0 flex-1 flex-col gap-xs">
                <div className="flex min-h-control min-w-0 items-center gap-s">
                  <SheetTitle className="truncate text-title! font-strong text-text">{title}</SheetTitle>
                  {mark}
                </div>
                {id && <div className="flex min-w-0 text-muted">{id}</div>}
                {labels && <div className="flex min-w-0">{labels}</div>}
              </div>
              {actions && <div className="flex shrink-0 items-center gap-s">{actions}</div>}
              <div className="shrink-0">
                <Button emphasis="quiet" does={leave}>
                  Close
                </Button>
              </div>
            </div>
            {tabs}
          </header>
          <div className="min-h-0 flex-1 overflow-y-auto p-xl">{children}</div>
        </SheetPrimitive.Content>
      </SheetPrimitive.Portal>
      {asking && (
        <Confirm
          asking={{ title: "Leave without saving?", says: "What you changed in this form is not saved and will be lost.", confirm: "Leave" }}
          go={async () => {
            setAsking(false);
            shut();
          }}
          cancel={() => setAsking(false)}
        />
      )}
    </ShadcnSheet>
  );
}
