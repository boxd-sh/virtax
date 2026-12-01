import type { BlockName, NetName } from "@/api/types/machine";
import type { Device, DiskId, NetworkId } from "@/api/types/model";
import { AddButton, RemoveButton } from "@/ui/button";
import { ListField } from "@/ui/list-field";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";
import { called } from "../words";
import { useFreeDisks, useNetworks, type Draft, type LinedUp } from "./draft";
import { EgressField } from "./egress-field";
import { namesHint } from "./names";

export function DeviceFields({ draft, set }: { draft: Draft; set: (next: Draft) => void }) {
  const disks = useFreeDisks();
  const networks = useNetworks();
  const oci = draft.origin === "oci";
  const devices = draft.devices;
  const change = (at: number, next: Device) => set({ ...draft, devices: devices.map((device, here) => (here === at ? next : device)) });
  const lined = (at: number, next: LinedUp) => set({ ...draft, linedUp: draft.linedUp.map((device, here) => (here === at ? next : device)) });
  const blocks = devices.filter((device) => device.kind === "block").length;
  const nets = devices.filter((device) => device.kind === "net").length;
  const networkOptions = networks.map((network) => ({ value: network.id, label: called(network, network.id) }));
  return (
    <>
      {draft.origin === "point" && (
        <Section title="The point's devices" says="A machine made from a point has the same devices as the point, with the same names.">
          <div className="flex flex-col gap-l">
            {draft.linedUp.map((device, at) =>
              device.kind === "block" ? (
                <SelectField<"copy" | "same">
                  key={device.name}
                  label={`Disk ${device.name}`}
                  shape="segments"
                  options={[
                    { value: "copy", label: "A copy of the point's" },
                    { value: "same", label: "The disk it was taken of" },
                  ]}
                  chosen={device.use}
                  choose={(use) => use && lined(at, { ...device, use })}
                />
              ) : (
                <div key={device.name} className="grid grid-cols-2 items-start gap-m">
                  <SelectField<NetworkId>
                    label={`Net ${device.name}: network`}
                    shape="menu"
                    options={networkOptions}
                    chosen={device.network}
                    choose={(network) => network && lined(at, { ...device, network })}
                  />
                  <TextField
                    label={`Net ${device.name}: address`}
                    holds={device.address ?? ""}
                    set={(address) => lined(at, { ...device, address: address || undefined })}
                    hint="A new address is assigned unless you type one."
                    optional
                    mono
                  />
                </div>
              ),
            )}
          </div>
        </Section>
      )}
      <Section title={draft.origin === "point" ? "More disks and nets" : "Disks and nets"} says="In addition to the boot disk. A machine without a net cannot reach anything over a network, and nothing can reach it.">
        <div className="flex flex-col gap-xl">
          {devices.map((device, at) => (
            <div key={at} className="flex flex-col gap-l">
              <div className="flex items-start gap-m">
                <TextField
                  label="Name"
                  holds={device.name}
                  set={(name) => change(at, device.kind === "block" ? { ...device, name: name as BlockName } : { ...device, name: name as NetName })}
                  mono
                  className="flex-1"
                />
                <div className="box-content flex h-control items-center pt-5">
                  <RemoveButton does={() => set({ ...draft, devices: devices.filter((_, here) => here !== at) })} />
                </div>
              </div>
              {device.kind === "block" ? (
                <div className={oci ? "grid grid-cols-2 items-start gap-m" : "flex flex-col"}>
                  <SelectField<DiskId>
                    label="Disk"
                    shape="menu"
                    options={disks.map((disk) => ({ value: disk.id, label: called(disk, disk.id) }))}
                    chosen={device.disk === "" ? undefined : device.disk}
                    choose={(disk) => disk && change(at, { ...device, disk })}
                  />
                  {oci && <TextField label="Mount at" holds={device.mountAt ?? ""} set={(mountAt) => change(at, { ...device, mountAt: mountAt || undefined })} example="/data" optional mono />}
                </div>
              ) : (
                <div className="flex flex-col gap-l">
                  <SelectField<NetworkId>
                    label="Network"
                    shape="menu"
                    options={networkOptions}
                    chosen={device.network === "" ? undefined : device.network}
                    choose={(network) => network && change(at, { ...device, network })}
                  />
                  <TextField
                    label="Address"
                    holds={device.address ?? ""}
                    set={(address) => change(at, { ...device, address: address || undefined })}
                    hint="An IPv4 address that no other net in the cluster uses. Leave it empty to have one assigned."
                    optional
                    mono
                  />
                  <EgressField holds={device.egress} set={(egress) => change(at, { ...device, egress })} />
                  <ListField
                    label="Names on its network"
                    holds={device.names ?? []}
                    set={(names) => change(at, { ...device, names: names.length > 0 ? names : undefined })}
                    add="Add a name"
                    example="db"
                    hint={namesHint}
                    optional
                    mono
                  />
                </div>
              )}
            </div>
          ))}
          <div className="flex items-center gap-s">
            <AddButton does={() => set({ ...draft, devices: [...devices, { kind: "block", name: `data${blocks + 1}`, disk: "" }] })}>
              Add a disk
            </AddButton>
            <AddButton does={() => set({ ...draft, devices: [...devices, { kind: "net", name: `eth${nets}`, network: networks[0]?.id ?? "", egress: true }] })}>
              Add a net
            </AddButton>
          </div>
        </div>
      </Section>
    </>
  );
}
