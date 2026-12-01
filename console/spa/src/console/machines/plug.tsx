import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Device, DiskId, Egress, NetworkId } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { bytes } from "@/ui/byte-count";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { SelectField } from "@/ui/select-field";
import { ListField } from "@/ui/list-field";
import { Sheet } from "@/ui/sheet";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { called } from "../words";
import { EgressField } from "./egress-field";
import { namesHint } from "./names";
import { useFreeDisks, useNetworks } from "./draft";

type Filled = { name: string; disk?: DiskId; mountAt?: string; network?: NetworkId; address?: string; egress?: Egress; names?: string[] };

export function Plug({ machine, back }: { machine: Placed; back: () => void }) {
  const name = called(machine, machine.id);
  const [kind, setKind] = useState<Device["kind"]>("block");
  const [device, setDevice] = useState<Filled>({ name: "" });
  const disks = useFreeDisks();
  const networks = useNetworks();
  const [failure, setFailure] = useState<Failure | undefined>();
  const fill = (next: Partial<Filled>) => setDevice((now) => ({ ...now, ...next }));
  const plugged: Device =
    kind === "block"
      ? { kind: "block", name: device.name, disk: device.disk ?? "", ...(device.mountAt ? { mountAt: device.mountAt } : {}) }
      : { kind: "net", name: device.name, network: device.network ?? "", ...(device.address ? { address: device.address } : {}), ...(device.egress !== undefined ? { egress: device.egress } : {}), ...(device.names?.length ? { names: device.names } : {}) };
  return (
    <Sheet title={`Plug into ${name}`} breadth="narrow" close={back}>
      <Form
        submit={kind === "block" ? "Plug in disk" : "Plug in net"}
        does={async () => {
          const answer = await api.machine.plug({ machine: machine.id, device: plugged });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Plugged ${device.name} into ${name}` });
          back();
        }}
        cancel={back}
        failure={failure}
        ready={device.name === "" ? "Give it a name" : kind === "block" && !device.disk ? "Choose a disk" : kind === "net" && !device.network ? "Choose a network" : true}
      >
        <SelectField<Device["kind"]>
          label="What"
          shape="segments"
          options={[
            { value: "block", label: "A disk" },
            { value: "net", label: "A net" },
          ]}
          chosen={kind}
          choose={(next) => next && setKind(next)}
        />
        <TextField label="Name" holds={device.name} set={(typed) => fill({ name: typed })} hint="The device's name inside this machine. No other device in the machine may use it." mono />
        {kind === "block" ? (
          <div className="flex flex-col gap-xl">
            <SelectField<DiskId>
              label="Disk"
              shape="menu"
              options={disks.map((disk) => ({ value: disk.id, label: called(disk, disk.id), says: bytes(disk.size) }))}
              chosen={device.disk}
              choose={(next) => fill({ disk: next })}
              hint="Only disks that are ready, not frozen, and not used by any machine."
            />
            {machine.shape.kind === "oci" && (
              <TextField label="Mount at" holds={device.mountAt ?? ""} set={(typed) => fill({ mountAt: typed || undefined })} example="/data" hint="Where its file system appears inside the machine." optional mono />
            )}
          </div>
        ) : (
          <div className="flex flex-col gap-xl">
            <SelectField<NetworkId>
              label="Network"
              shape="menu"
              options={networks.map((network) => ({ value: network.id, label: called(network, network.id) }))}
              chosen={device.network}
              choose={(next) => fill({ network: next })}
            />
            <TextField
              label="Address"
              holds={device.address ?? ""}
              set={(typed) => fill({ address: typed || undefined })}
              example="10.0.0.12"
              hint="An IPv4 address that no other net in the cluster uses. Leave it empty to have one assigned."
              optional
              mono
            />
            <EgressField holds={device.egress} set={(next) => fill({ egress: next })} />
            <ListField label="Names on its network" holds={device.names ?? []} set={(next) => fill({ names: next })} add="Add a name" example="db" hint={namesHint} optional mono />
          </div>
        )}
      </Form>
    </Sheet>
  );
}
