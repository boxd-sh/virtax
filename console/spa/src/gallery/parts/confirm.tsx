import { useState } from "react";
import { Button } from "@/ui/button";
import { Confirm, confirm, type Asking } from "@/ui/confirm";
import { tell } from "@/ui/notice";

export const title = "Confirm";

const wait = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));

const plain: Asking = { title: "Stop web-1?", says: "Whatever runs on it stops. Its disks stay.", confirm: "Stop machine" };
const typed: Asking = {
  title: "Remove the disk data-1?",
  says: "Everything on data-1 is lost for good. The machine it was on stays.",
  confirm: "Remove disk",
  typed: "data-1",
};

export default function ConfirmPart() {
  const [open, setOpen] = useState(false);
  return (
    <div className="flex flex-wrap gap-s">
      <Button emphasis="danger" does={async () => tell({ tone: "done", says: (await confirm(plain)) ? "Went ahead" : "Cancelled" })}>
        Ask
      </Button>
      <Button emphasis="danger" does={async () => tell({ tone: "done", says: (await confirm(typed)) ? "Went ahead" : "Cancelled" })}>
        Ask with typed words
      </Button>
      <Button does={() => setOpen(true)}>Ask, going ahead takes a while</Button>
      {open && (
        <Confirm
          asking={plain}
          go={async () => {
            await wait(1500);
            setOpen(false);
          }}
          cancel={() => setOpen(false)}
        />
      )}
    </div>
  );
}
