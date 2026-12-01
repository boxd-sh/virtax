import { useState } from "react";
import { SelectField } from "@/ui/select-field";

export const title = "SelectField";

type Kind = "vm" | "oci";

const workers = Array.from({ length: 14 }, (_, index) => ({ value: `worker-${index + 1}`, label: `worker-${index + 1}`, says: `${(index % 4) + 2} machines`, off: index === 3 ? "Drained" : undefined }));

export default function SelectFieldPart() {
  const [image, setImage] = useState<string | undefined>("ubuntu-24.04");
  const [worker, setWorker] = useState<string | undefined>();
  const [look, setLook] = useState<string | undefined>("system");
  const [kind, setKind] = useState<Kind | undefined>("vm");
  const [network, setNetwork] = useState<string | undefined>();
  return (
    <div className="grid max-w-[880px] grid-cols-2 gap-xl">
      <SelectField
        label="Image"
        shape="menu"
        options={[
          { value: "ubuntu-24.04", label: "ubuntu-24.04", says: "The default image" },
          { value: "debian-12", label: "debian-12" },
          { value: "alpine-3.20", label: "alpine-3.20", off: "Not on any worker yet" },
        ]}
        chosen={image}
        choose={setImage}
        hint="What the machine boots from."
      />
      <SelectField label="Worker" shape="menu" options={workers} chosen={worker} choose={setWorker} optional none="Any worker" hint="More than 8: type to find one." />
      <SelectField
        label="Look"
        shape="segments"
        options={[
          { value: "system", label: "System" },
          { value: "light", label: "Light" },
          { value: "dark", label: "Dark" },
        ]}
        chosen={look}
        choose={setLook}
      />
      <SelectField
        label="Network"
        shape="segments"
        options={[
          { value: "default", label: "default" },
          { value: "storage", label: "storage" },
        ]}
        chosen={network}
        choose={setNetwork}
        optional
        none="None"
      />
      <div className="col-span-2">
        <SelectField<Kind>
          label="Kind"
          shape="cards"
          options={[
            { value: "vm", label: "Virtual machine", says: "A whole computer with its own kernel." },
            { value: "oci", label: "Container", says: "An OCI image run on a worker's kernel." },
          ]}
          chosen={kind}
          choose={setKind}
          hint="The rest of the form follows from this."
        />
      </div>
    </div>
  );
}
