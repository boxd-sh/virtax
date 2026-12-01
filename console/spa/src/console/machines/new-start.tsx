import type { DiskId, Point, PointId } from "@/api/types/model";
import { Callout } from "@/ui/callout";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { SecretField } from "../secret-field";
import { called, shortened } from "../words";
import { linedUpFor, useFreeDisks, type Boot, type Draft, type Origin } from "./draft";

export function StartFrom({ draft, set }: { draft: Draft; set: (next: Draft) => void }) {
  const disks = useFreeDisks();
  const listed = useKept(() => api.point.list({}), about.point, []);
  const points: Point[] = listed.state === "ready" ? listed.value.points : [];
  const point = points.find((one) => one.id === draft.point);
  const boot = draft.boot;
  const by = (next: Boot) => set({ ...draft, boot: next });
  return (
    <Section title="Start from">
      <div className="flex flex-col gap-l">
        <SelectField<Origin>
          label="The machine starts from"
          shape="cards"
          options={[
            { value: "oci", label: "An OCI image", says: "Runs a command from the image's files, much like a container, using virtax's own kernel and init." },
            { value: "efi", label: "An EFI disk", says: "Boots a complete system of its own through firmware, like a physical computer." },
            { value: "point", label: "A point", says: "Continues from where another machine was at the moment the point was captured." },
          ]}
          chosen={draft.origin}
          choose={(origin) => origin && set({ ...draft, origin, boot: origin === "oci" ? { by: "image", image: "" } : origin === "efi" ? { by: "url", url: "" } : { by: "copy" } })}
        />
        {draft.origin === "oci" && (
          <div className="flex flex-col gap-l">
            <SelectField<Boot["by"]>
              label="Boot disk"
              shape="segments"
              options={[
                { value: "image", label: "New from an image" },
                { value: "disk", label: "A disk I have" },
              ]}
              chosen={boot.by}
              choose={(next) => by(next === "disk" ? { by: "disk" } : { by: "image", image: "" })}
            />
            {boot.by === "image" && (
              <div className="flex flex-col gap-l">
                <TextField label="Image" holds={boot.image} set={(image) => by({ ...boot, image })} example="docker.io/library/nginx:1.27" hint="In the usual registry format, such as docker.io/library/nginx:1.27. It is downloaded once, however many disks are made from it." mono />
                <TextField label="Registry username" holds={boot.username ?? ""} set={(username) => by({ ...boot, username })} hint="Only needed for a private image." optional mono />
                {boot.username && (
                  <SecretField label="Registry password" holds={typeof boot.password === "object" ? boot.password : undefined} set={(password) => by({ ...boot, password })} hint="Taken from a secret. You can also type it below instead." />
                )}
                {boot.username && typeof boot.password !== "object" && (
                  <TextField label="Or type the password" holds={boot.password ?? ""} set={(password) => by({ ...boot, password })} hidden />
                )}
              </div>
            )}
          </div>
        )}
        {draft.origin === "efi" && (
          <div className="flex flex-col gap-l">
            <SelectField<Boot["by"]>
              label="Boot disk"
              shape="segments"
              options={[
                { value: "url", label: "New from an address" },
                { value: "disk", label: "A disk I have" },
              ]}
              chosen={boot.by}
              choose={(next) => by(next === "disk" ? { by: "disk" } : { by: "url", url: "" })}
            />
            {boot.by === "url" && (
              <TextField label="Address of a raw disk image" holds={boot.url} set={(url) => by({ by: "url", url })} example="https://example.com/images/debian-13.raw" hint="The disk will contain exactly what the address serves, byte for byte." mono />
            )}
          </div>
        )}
        {(draft.origin === "oci" || draft.origin === "efi") && boot.by === "disk" && (
          <SelectField<DiskId>
            label="Disk"
            shape="menu"
            options={disks.map((disk) => ({ value: disk.id, label: called(disk, disk.id), says: disk.says ? `From the image ${disk.says.image}` : undefined }))}
            chosen={boot.disk}
            choose={(disk) => by({ by: "disk", disk })}
            hint="Only disks that are ready, not frozen, and not used by any machine. The disk remains a separate disk and is kept after the machine is removed."
          />
        )}
        {draft.origin === "point" && (
          <div className="flex flex-col gap-l">
            <SelectField<PointId>
              label="Point"
              shape="menu"
              options={points.map((one) => ({ value: one.id, label: called(one, one.id), says: `Of the machine ${shortened(one.of)}, ${one.shape.kind}` }))}
              chosen={draft.point}
              choose={(next) => {
                const chosen = points.find((one) => one.id === next);
                set({ ...draft, point: next, linedUp: chosen ? linedUpFor(chosen) : [] });
              }}
            />
            {point && (
              <SelectField<Boot["by"]>
                label="Boot disk"
                shape="cards"
                options={[
                  { value: "copy", label: "A copy of the point's", says: "A new disk that shares the contents of the point's boot disk and writes its changes to a layer of its own. No data is copied." },
                  { value: "same", label: "The disk the point was taken of", says: "Only possible when nothing has written to it since the point was captured and no machine uses it now." },
                ]}
                chosen={boot.by}
                choose={(next) => by(next === "same" ? { by: "same" } : { by: "copy" })}
              />
            )}
            {point && (
              <Callout tone="note" title="It keeps the point's kind and size">
                {`It is ${point.shape.kind}, with ${point.shape.cpus} processors and the point's memory, and it continues from where that machine was. The system inside is told that it started from a point, so it can change anything that must not be the same in two machines.`}
              </Callout>
            )}
          </div>
        )}
      </div>
    </Section>
  );
}
