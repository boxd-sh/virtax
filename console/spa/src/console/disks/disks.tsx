import { useState } from "react";
import type { Disk } from "@/api/types/model";
import { Button } from "@/ui/button";
import { ByteCount } from "@/ui/byte-count";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { DataTable } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { DiskMark } from "../marks";
import { go, type Place } from "../places";
import { called, seen } from "../words";
import { diskActions, forEachDisk, type DiskForm } from "./actions";
import { listed } from "./listed";
import { NewDisk } from "./new";
import { DiskSheet, openWith } from "./sheet";

export function Disks({ place }: { place: Extract<Place, { at: "disks" }> }) {
  const { narrowing, narrow, order, sort, only, keep } = listed(place, { by: "Name", going: "up" });
  const frozen: boolean | undefined = only("frozen") === "yes" ? true : only("frozen") === "no" ? false : undefined;
  const unused: true | undefined = only("unused") === "yes" ? true : undefined;
  const [selected, select] = useState<Disk[]>([]);

  const disks = useKept(
    () => api.disk.list({ frozen, unused, labels: narrowing.labels, tags: narrowing.tags }),
    about.disk,
    [frozen, unused, JSON.stringify(narrowing.labels), narrowing.tags.join("\n")],
  );

  const open = (disk: Disk, form: DiskForm): void => {
    openWith(disk.id, form);
    go({ ...place, open: disk.id });
  };

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Disks"
        count={disks.state === "ready" ? disks.value.disks.length : undefined}
        says="Disks exist independently of machines. A machine boots from one disk and can have more."
        actions={
          <Button emphasis="primary" does={() => go({ ...place, open: "new" })}>
            New disk
          </Button>
        }
      />
      <Behind since={disks.behind} />
      <DataTable<Disk>
        rows={disks.state === "ready" ? { ...disks, value: disks.value.disks } : disks}
        noun={["disk", "disks"]}
        id={(disk) => disk.id}
        columns={[
          { heading: "Name", shows: (disk) => called(disk, disk.id), sorts: (disk) => called(disk, disk.id), waits: "word" },
          { heading: "State", shows: (disk) => <DiskMark disk={disk} />, waits: "mark" },
          { heading: "Size", shows: (disk) => <ByteCount of={disk.size} />, sorts: (disk) => disk.size, waits: "number", align: "end" },
          { heading: "Image", shows: (disk) => disk.says?.image, sorts: (disk) => disk.says?.image ?? "", waits: "id", mono: true },
          { heading: "Made", shows: (disk) => <Moment at={new Date(disk.made)} form="ago" />, sorts: (disk) => new Date(disk.made), waits: "word" },
          { heading: "Labels", shows: (disk) => <Labels labels={disk.labels} tags={disk.tags} />, waits: "chips" },
        ]}
        order={order}
        sort={sort}
        open={(disk) => go({ ...place, open: disk.id })}
        actions={(disk) => diskActions(disk, (form) => open(disk, form))}
        each={forEachDisk}
        selected={selected}
        select={select}
        narrowing={narrowing}
        narrow={narrow}
        seen={seen(disks.state === "ready" ? disks.value.disks : [])}
        more={
          <>
            <SelectField<boolean>
              label="Frozen"
              shape="menu"
              bare
              none="Frozen or not"
              options={[
                { value: true, label: "Frozen only", says: "Disks that never change, such as those of a point" },
                { value: false, label: "Not frozen" },
              ]}
              chosen={frozen}
              choose={(next) => keep("frozen", next === undefined ? undefined : next ? "yes" : "no")}
              triggerClassName="w-auto"
            />
            <SelectField<true>
              label="Use"
              shape="menu"
              bare
              none="In use or not"
              options={[{ value: true, label: "Unused only", says: "Disks that no machine uses as a block" }]}
              chosen={unused}
              choose={(next) => keep("unused", next ? "yes" : undefined)}
              triggerClassName="w-auto"
            />
          </>
        }
        narrowed={frozen !== undefined || unused !== undefined}
        empty={{
          title: "No disks yet",
          says: "A disk holds a file system or the image of a complete system. It can start empty, be made from an OCI image or from a disk image at an address, or be a copy of another disk. Copies share their contents and use no extra space until one of them is written to.",
          first: { label: "New disk", does: () => go({ ...place, open: "new" }) },
        }}
        again={disks.again}
      />
      {place.open === "new" || (typeof place.open === "object" && "new" in place.open) ? (
        <NewDisk key={typeof place.open === "object" ? place.open.new.copy : "new"} from={typeof place.open === "object" ? place.open.new : undefined} />
      ) : (
        place.open && <DiskSheet key={place.open} id={place.open} />
      )}
    </div>
  );
}
