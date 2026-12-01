import { useState } from "react";
import type { UsesService } from "@/api/types/model";
import type { GuestService, Json, ServiceName } from "@/api/types/services";
import { RemoveButton } from "@/ui/button";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { useKept } from "../current";

function written(config: Json | undefined): string {
  return config === undefined ? "" : JSON.stringify(config, null, 2);
}

function read(typed: string): { config: Json | undefined } | undefined {
  if (typed.trim() === "") return { config: undefined };
  try {
    return { config: JSON.parse(typed) as Json };
  } catch {
    return undefined;
  }
}

function ConfigField({ holds, set }: { holds: Json | undefined; set: (config: Json | undefined) => void }) {
  const [typed, setTyped] = useState(() => written(holds));
  const now = read(typed);
  if (now !== undefined && JSON.stringify(now.config) !== JSON.stringify(holds)) setTyped(written(holds));
  return (
    <TextField
      label="Config"
      lines="many"
      holds={typed}
      set={(next) => {
        setTyped(next);
        const config = read(next);
        if (config !== undefined) set(config.config);
      }}
      hint="JSON passed to the service when it starts, and again whenever it changes."
      problem={now === undefined ? "Not valid JSON" : undefined}
      optional
      mono
    />
  );
}

export function ServicesField({ holds, set }: { holds: UsesService[]; set: (next: UsesService[]) => void }) {
  const listed = useKept(() => api.guestService.list({}), [], []);
  const offered: GuestService[] = listed.state === "ready" ? listed.value.guestServices : [];
  return (
    <div className="flex flex-col gap-l">
      {holds.length === 0 ? (
        <p className="text-body text-muted">No guest services.</p>
      ) : (
        <div className="flex flex-col gap-xl">
          {holds.map((uses, at) => (
            <div key={uses.service} className="flex flex-col gap-s">
              <div className="flex min-h-control items-center justify-between gap-m">
                <span className="truncate font-mono text-body text-text">{uses.service}</span>
                <RemoveButton does={() => set(holds.filter((_, here) => here !== at))} />
              </div>
              <ConfigField holds={uses.config} set={(config) => set(holds.map((one, here) => (here === at ? { service: one.service, ...(config === undefined ? {} : { config }) } : one)))} />
            </div>
          ))}
        </div>
      )}
      <SelectField<ServiceName>
        label="Add a guest service"
        shape="menu"
        options={offered
          .filter((service) => !holds.some((uses) => uses.service === service.name))
          .map((service) => ({ value: service.name, label: service.name, says: `The image ${service.image}` }))}
        chosen={undefined}
        choose={(service) => service && set([...holds, { service }])}
        hint="Guest services are defined in the cluster's configuration; each machine chooses which of them it uses."
        optional
      />
    </div>
  );
}
