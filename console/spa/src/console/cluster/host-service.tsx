import type { SecretRef } from "@/api/types/model";
import type { HostService, ServiceName } from "@/api/types/services";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Problem } from "@/ui/problem";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { close, go } from "../places";
import { called } from "../words";

function Variable({ value }: { value: string | SecretRef }) {
  if (typeof value === "string") return <CopyText value={value} />;
  return (
    <Button emphasis="quiet" size="small" does={() => go({ at: "secrets", open: value.store })}>
      {`the secret ${value.name} in the store ${called({}, value.store)}`}
    </Button>
  );
}

function Variables({ of }: { of: Record<string, string | SecretRef> }) {
  const entries = Object.entries(of);
  if (entries.length === 0) return <span>none</span>;
  return (
    <ul className="flex flex-col gap-xs">
      {entries.map(([key, value]) => (
        <li key={key} className="flex min-w-0 flex-wrap items-center gap-x-m">
          <span className="shrink-0 font-mono">{key}</span>
          <Variable value={value} />
        </li>
      ))}
    </ul>
  );
}

export function HostServiceSheet({ name }: { name: ServiceName }) {
  const service = useKept(() => api.hostService.get({ service: name }), [], [name]);
  return (
    <Sheet title={name} id={<CopyText value={name} />} close={close}>
      <div className="flex flex-col gap-xl">
        <Callout tone="note" title="Set in the configuration">
          Host services are set in the cluster's configuration and are read-only here. Every worker runs its own copy, which the machines on that worker reach at the worker's address.
        </Callout>
        {service.state === "failed" ? (
          <Problem of={service.failure} />
        ) : (
          <div className="flex flex-col">
            <Behind since={service.behind} />
            <Details<HostService>
              of={service.state === "ready" ? service.value : undefined}
              fields={{
                Address: (one) => <CopyText value={one.at} />,
                Image: (one) => <CopyText value={one.image} />,
                Command: (one) => (one.command ? <CopyText value={one.command.join(" ")} /> : "what the image says to run"),
                Arguments: (one) => (one.args && one.args.length > 0 ? <CopyText value={one.args.join(" ")} /> : "none"),
                Config: (one) => (one.config === undefined ? "none" : <CopyText value={JSON.stringify(one.config, null, 2)} showing="block" />),
                Variables: (one) => <Variables of={one.variables ?? {}} />,
              }}
            />
          </div>
        )}
      </div>
    </Sheet>
  );
}
