import { fail } from "@/kit/failure";
import { Button } from "@/ui/button";
import { Notice, tell } from "@/ui/notice";

export const title = "Notices";

export default function NoticePart() {
  return (
    <div className="flex flex-col gap-l">
      <div className="flex flex-wrap gap-s">
        <Button does={() => tell({ tone: "done", says: "Stopped web-1" })}>Tell done</Button>
        <Button does={() => tell({ tone: "failed", says: "Stop did not work", failures: [fail("conflict", "the machine is paused", { machine: "web-1" })] })}>Tell failed</Button>
        <Button
          does={() =>
            tell({
              tone: "partly",
              says: "Started 4 machines; 2 did not work",
              failures: [fail("conflict", "web-3 is already running", { machine: "web-3" }), fail("unavailable", "the worker did not answer", { worker: "w-2" })],
            })
          }
        >
          Tell partly
        </Button>
      </div>
      <div className="flex flex-col gap-s">
        <h3 className="text-small text-faint">Each tone, as it shows</h3>
        <div className="flex flex-wrap items-start gap-m">
          <Notice of={{ tone: "done", says: "Stopped web-1" }} close={() => undefined} />
          <Notice of={{ tone: "failed", says: "Stop did not work", failures: [fail("conflict", "the machine is paused", { machine: "web-1" })] }} close={() => undefined} />
          <Notice of={{ tone: "partly", says: "Started 4 machines; 1 did not work", failures: [fail("conflict", "web-3 is already running")] }} close={() => undefined} />
        </div>
      </div>
    </div>
  );
}
