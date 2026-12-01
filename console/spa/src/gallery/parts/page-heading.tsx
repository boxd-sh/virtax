import { Button } from "@/ui/button";
import { PageHeading } from "@/ui/page-heading";

export const title = "PageHeading";

export default function PageHeadingPart() {
  return (
    <div className="flex flex-col gap-l">
      <PageHeading
        title="Machines"
        count={24}
        says="A machine is a computer of its own, with its own disks, networks and address."
        actions={
          <>
            <Button does={() => undefined}>Import</Button>
            <Button emphasis="primary" does={() => undefined}>
              New machine
            </Button>
          </>
        }
      />
      <PageHeading title="Events" />
    </div>
  );
}
