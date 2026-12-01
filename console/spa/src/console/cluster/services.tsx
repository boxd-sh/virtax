import type { GuestService, HostService } from "@/api/types/services";
import { CopyText } from "@/ui/copy";
import { PageHeading } from "@/ui/page-heading";
import { DataTable, type Order } from "@/ui/table";
import { Tabs } from "@/ui/tabs";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { go, replace, type Narrowed, type Place } from "../places";
import { GuestServiceSheet } from "./guest-service";
import { HostServiceSheet } from "./host-service";

type Here = Extract<Place, { at: "services" }>;
type Kind = "host" | "guest";

export function Services({ place }: { place: Here }) {
  const asked = place.narrowed?.more?.tab;
  const tab: Kind = place.open ? ("guest" in place.open ? "guest" : "host") : asked === "guest" ? "guest" : "host";
  const order: Order = place.narrowed?.sort ? { by: place.narrowed.sort, going: place.narrowed.going ?? "up" } : { by: "Name", going: "up" };
  const hosts = useKept(() => api.hostService.list({}), [], []);
  const guests = useKept(() => api.guestService.list({}), [], []);
  const kept = (next: Kind): Narrowed | undefined => (next === "guest" ? { more: { tab: "guest" } } : undefined);
  const sorted = (next: Order): Narrowed => ({ ...kept(tab), sort: next.by, going: next.going });

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Services"
        says="Programs added to virtax through the cluster's configuration, and read-only here. A host service runs on every worker alongside the machines; a guest service runs inside each oci machine that is given it."
      />
      <div className="flex flex-col gap-l">
        <Tabs<Kind>
          tabs={[
            { key: "host", label: "Host services", count: hosts.state === "ready" ? hosts.value.hostServices.length : undefined },
            { key: "guest", label: "Guest services", count: guests.state === "ready" ? guests.value.guestServices.length : undefined },
          ]}
          current={tab}
          choose={(next) => replace({ at: "services", narrowed: kept(next) })}
        />
        {tab === "host" ? (
          <div className="flex flex-col">
            <Behind since={hosts.behind} />
            <DataTable<HostService>
              rows={hosts.state === "ready" ? { ...hosts, value: hosts.value.hostServices } : hosts}
              noun={["host service", "host services"]}
              id={(service) => service.name}
              columns={[
                { heading: "Name", shows: (service) => service.name, sorts: (service) => service.name, waits: "word", mono: true },
                { heading: "Address", shows: (service) => <CopyText value={service.at} />, sorts: (service) => service.at, waits: "id", mono: true },
                { heading: "Image", shows: (service) => service.image, sorts: (service) => service.image, waits: "line", mono: true },
              ]}
              order={order}
              sort={(next) => replace({ ...place, narrowed: sorted(next) })}
              open={(service) => go({ at: "services", open: { host: service.name }, narrowed: place.narrowed })}
              empty={{
                title: "No host services",
                says: "A host service is a program that every worker runs alongside its machines. Each machine reaches it at the same address, whichever worker it is on. Host services are added in the cluster's configuration, not here.",
              }}
              again={hosts.again}
            />
          </div>
        ) : (
          <div className="flex flex-col">
            <Behind since={guests.behind} />
            <DataTable<GuestService>
              rows={guests.state === "ready" ? { ...guests, value: guests.value.guestServices } : guests}
              noun={["guest service", "guest services"]}
              id={(service) => service.name}
              columns={[
                { heading: "Name", shows: (service) => service.name, sorts: (service) => service.name, waits: "word", mono: true },
                { heading: "Image", shows: (service) => service.image, sorts: (service) => service.image, waits: "line", mono: true },
                { heading: "Told about", shows: (service) => (service.hooks.length === 0 ? "nothing" : service.hooks.join(", ")), waits: "word" },
              ]}
              order={order}
              sort={(next) => replace({ ...place, narrowed: sorted(next) })}
              open={(service) => go({ at: "services", open: { guest: service.name }, narrowed: place.narrowed })}
              empty={{
                title: "No guest services",
                says: "A guest service is a program that virtax runs inside an oci machine. Callers reach it through the cluster, without the machine opening a port. Guest services are added in the cluster's configuration, and can then be given to machines.",
              }}
              again={guests.again}
            />
          </div>
        )}
      </div>
      {place.open && "host" in place.open && <HostServiceSheet key={place.open.host} name={place.open.host} />}
      {place.open && "guest" in place.open && <GuestServiceSheet key={place.open.guest} name={place.open.guest} />}
    </div>
  );
}
