import { useEffect, useState } from "react";
import type { Certificate, IssuerName } from "@/api/types/certificates";
import { Button } from "@/ui/button";
import { Labels } from "@/ui/labels";
import { Moment } from "@/ui/moment";
import { PageHeading } from "@/ui/page-heading";
import { SelectField } from "@/ui/select-field";
import { DataTable, type Column } from "@/ui/table";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { CertificateMark } from "../marks";
import { go, replace, type Place } from "../places";
import { seen } from "../words";
import { certificateActions, forEachCertificate } from "./certificate-actions";
import { useIssuers } from "./certificate-choice";
import { NewCertificate } from "./certificate-new";
import { CertificateSheet, openDescribing } from "./certificate-sheet";
import { useListed } from "./hosts";

const never = new Date(8.64e15);

const columns: Column<Certificate>[] = [
  { heading: "Names", shows: (certificate) => certificate.hostnames.join(", "), sorts: (certificate) => certificate.hostnames[0] ?? "", waits: "line", mono: true },
  { heading: "State", shows: (certificate) => <CertificateMark certificate={certificate} />, sorts: (certificate) => certificate.state, waits: "mark" },
  {
    heading: "From",
    shows: (certificate) => (certificate.source.kind === "issuer" ? certificate.source.issuer : "Made elsewhere"),
    sorts: (certificate) => (certificate.source.kind === "issuer" ? certificate.source.issuer : ""),
    waits: "word",
  },
  {
    heading: "Expires",
    shows: (certificate) => <Moment at={certificate.expires === undefined ? undefined : new Date(certificate.expires)} form="ago" />,
    sorts: (certificate) => (certificate.expires === undefined ? never : new Date(certificate.expires)),
    waits: "word",
  },
  { heading: "Name", shows: (certificate) => certificate.name, sorts: (certificate) => certificate.name ?? "", waits: "word" },
  { heading: "Made", shows: (certificate) => <Moment at={new Date(certificate.made)} form="ago" />, sorts: (certificate) => new Date(certificate.made), waits: "word" },
  { heading: "Labels", shows: (certificate) => <Labels labels={certificate.labels} tags={certificate.tags} />, waits: "chips" },
];

const idOf = (certificate: Certificate) => certificate.id;

function useSettled(value: string, wait: number): string {
  const [settled, setSettled] = useState(value);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), wait);
    return () => clearTimeout(timer);
  }, [value, wait]);
  return settled;
}

export function Certificates({ place }: { place: Extract<Place, { at: "certificates" }> }) {
  const { narrowing, narrow, order, sort, asked, keys } = useListed(place, "Expires", { issuer: undefined, covering: undefined });
  const issuer: IssuerName | undefined = place.issuer;
  const covering = place.covering ?? "";
  const looking = useSettled(covering, 300);
  const [selected, select] = useState<Certificate[]>([]);
  const certificates = useKept(
    () => api.certificate.list({ issuer, covering: looking === "" ? undefined : looking, ...asked }),
    about.certificate,
    [issuer, looking, ...keys],
  );
  const listed = useIssuers();
  const issuers = listed.state === "ready" ? listed.value.issuers : [];

  return (
    <div className="flex flex-col">
      <PageHeading
        title="Certificates"
        count={certificates.state === "ready" ? certificates.value.certificates.length : undefined}
        says="Certificates the cluster presents to callers when it ends TLS for a host. Each is either obtained from an issuer and renewed automatically, or made elsewhere and provided through secrets."
        actions={
          <Button emphasis="primary" does={() => go({ at: "certificates", open: "new" })}>
            New certificate
          </Button>
        }
      />
      <Behind since={certificates.behind} />
      <DataTable<Certificate>
        rows={certificates.state === "ready" ? { ...certificates, value: certificates.value.certificates } : certificates}
        noun={["certificate", "certificates"]}
        id={idOf}
        columns={columns}
        order={order}
        sort={sort}
        open={(certificate) => go({ ...place, open: certificate.id })}
        actions={(certificate) => certificateActions(certificate, () => openDescribing(certificate.id, place))}
        each={forEachCertificate}
        selected={selected}
        select={select}
        narrowing={narrowing}
        narrow={narrow}
        seen={seen(certificates.state === "ready" ? certificates.value.certificates : [])}
        more={
          <div className="flex items-center gap-s">
            <SelectField<IssuerName>
              label="Issuer"
              shape="menu"
              none="Any issuer"
              bare
              triggerClassName="w-[200px]"
              options={issuers.map((one) => ({ value: one.name, label: one.name }))}
              chosen={issuer}
              choose={(next) => replace({ ...place, issuer: next })}
            />
            <div className="w-[240px]">
              <TextField label="Covering a name" bare holds={covering} set={(typed) => replace({ ...place, covering: typed === "" ? undefined : typed })} example="Covering a name" mono />
            </div>
          </div>
        }
        narrowed={issuer !== undefined || covering !== ""}
        empty={{
          title: "No certificates yet",
          says: "A certificate proves to callers that a host's name is yours. Hosts usually get one automatically from the default issuer. Add one here to share it between hosts, to get it from another issuer, or to use one made elsewhere.",
          first: { label: "New certificate", does: () => go({ at: "certificates", open: "new" }) },
        }}
        again={certificates.again}
      />
      {place.open === "new" ? <NewCertificate /> : place.open && <CertificateSheet key={place.open} id={place.open} />}
    </div>
  );
}
