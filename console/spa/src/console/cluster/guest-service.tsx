import type { Hook } from "@/api/types/init";
import type { GuestService, ServiceName } from "@/api/types/services";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Problem } from "@/ui/problem";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { close } from "../places";

const moments: Record<Hook, string> = {
  "before-capture": "before a point of its machine is captured",
  "after-start-from-point": "after its machine starts from a point",
  "after-wake": "after its machine wakes",
};

export function GuestServiceSheet({ name }: { name: ServiceName }) {
  const service = useKept(() => api.guestService.get({ service: name }), [], [name]);
  return (
    <Sheet title={name} id={<CopyText value={name} />} close={close}>
      <div className="flex flex-col gap-xl">
        <Callout tone="note" title="Set in the configuration">
          Guest services are set in the cluster's configuration and are read-only here. To give one to an oci machine, use the Inside tab in the machine's settings.
        </Callout>
        {service.state === "failed" ? (
          <Problem of={service.failure} />
        ) : (
          <div className="flex flex-col">
            <Behind since={service.behind} />
            <Details<GuestService>
              of={service.state === "ready" ? service.value : undefined}
              fields={{
                Image: (one) => <CopyText value={one.image} />,
                Command: (one) => <CopyText value={one.command.join(" ")} />,
                "Told about": (one) =>
                  one.hooks.length === 0 ? (
                    "nothing"
                  ) : (
                    <ul className="flex flex-col gap-xs">
                      {one.hooks.map((hook) => (
                        <li key={hook}>{moments[hook]}</li>
                      ))}
                    </ul>
                  ),
                "Keeps its data in": (one) => (one.keeps ? <CopyText value={one.keeps} /> : "nowhere: it keeps no data"),
              }}
            />
          </div>
        )}
      </div>
    </Sheet>
  );
}
