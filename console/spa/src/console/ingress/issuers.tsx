import type { IssuerSeen } from "@/api/types/certificates";
import { proves } from "@/api/types/certificates";
import { PageHeading } from "@/ui/page-heading";
import { StatusMark } from "@/ui/status";
import { DataTable, type Column } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { go, type Place } from "../places";
import { useListed } from "./hosts";
import { IssuerSheet } from "./issuer-sheet";

export function issuerKind(issuer: IssuerSeen): string {
  if (issuer.kind === "ca") return "Certificate authority the cluster holds";
  return { http: "ACME, proved over HTTP", dns: "ACME, proved over DNS", both: "ACME, proved over DNS or HTTP" }[proves(issuer)];
}

const idOf = (issuer: IssuerSeen) => issuer.name;

export function Issuers({ place }: { place: Extract<Place, { at: "issuers" }> }) {
  const { order, sort } = useListed(place, "Name");
  const issuers = useKept(() => api.issuer.list({}), [], []);
  const standard = issuers.state === "ready" ? issuers.value.default : undefined;

  const columns: Column<IssuerSeen>[] = [
    { heading: "Name", shows: (issuer) => issuer.name, sorts: (issuer) => issuer.name, waits: "word", mono: true },
    { heading: "Kind", shows: issuerKind, sorts: issuerKind, waits: "line" },
    { heading: "Default", shows: (issuer) => (issuer.name === standard ? <StatusMark tone="good" label="default" /> : undefined), waits: "mark" },
    { heading: "Where", shows: (issuer) => (issuer.kind === "acme" ? issuer.directory : "In the cluster"), waits: "line", mono: true },
  ];

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Issuers"
        count={issuers.state === "ready" ? issuers.value.issuers.length : undefined}
        says="Where the cluster gets certificates from, as set in its configuration. They are read-only here, and their keys are never shown."
      />
      <Behind since={issuers.behind} />
      <DataTable<IssuerSeen>
        rows={issuers.state === "ready" ? { ...issuers, value: issuers.value.issuers } : issuers}
        noun={["issuer", "issuers"]}
        id={idOf}
        columns={columns}
        order={order}
        sort={sort}
        open={(issuer) => go({ at: "issuers", open: issuer.name })}
        empty={{
          title: "No issuers",
          says: "An issuer is where the cluster gets certificates for hosts: a certificate authority whose key it holds, or an ACME authority such as Let's Encrypt. Issuers are set in the cluster's configuration, which currently names none, so hosts need a certificate made elsewhere. Whoever runs the cluster can add issuers there.",
        }}
        again={issuers.again}
      />
      {place.open && <IssuerSheet key={place.open} name={place.open} />}
    </div>
  );
}
