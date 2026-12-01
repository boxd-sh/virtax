import type { CertificateId, IssuerName, IssuerSeen } from "@/api/types/certificates";
import { proves } from "@/api/types/certificates";
import type { HostName } from "@/api/types/names";
import { SelectField } from "@/ui/select-field";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { called } from "../words";

export type CertificateWay = { way: "default" } | { way: "issuer"; issuer?: IssuerName } | { way: "certificate"; certificate?: CertificateId };

export function useIssuers() {
  return useKept(() => api.issuer.list({}), [], []);
}

function kindOf(issuer: IssuerSeen): string {
  return issuer.kind === "ca" ? "A certificate authority the cluster holds" : { http: "ACME, proved over HTTP: no wildcards", dns: "ACME, proved over DNS: only names in the cluster's zones", both: "ACME. Proved over DNS for names in the cluster's zones, over HTTP for any other name" }[proves(issuer)];
}

export function CertificateChoice({ holds, set, hostname, offerDefault }: { holds: CertificateWay; set: (next: CertificateWay) => void; hostname: HostName | undefined; offerDefault: boolean }) {
  const listed = useIssuers();
  const issuers: { issuers: IssuerSeen[]; default?: IssuerName } = listed.state === "ready" ? listed.value : { issuers: [] };
  const covering = useKept(() => api.certificate.list({ covering: hostname }), about.certificate, [hostname]);
  return (
    <div className="flex flex-col gap-l">
      <SelectField<CertificateWay["way"]>
        label="Certificate"
        shape="cards"
        options={[
          ...(offerDefault
            ? [
                {
                  value: "default" as const,
                  label: "Get one from the default issuer",
                  says: issuers.default ? `The cluster obtains one from ${issuers.default} and keeps it with the host.` : undefined,
                  off: listed.state === "ready" && !issuers.default ? "The cluster's configuration does not name a default issuer" : undefined,
                },
              ]
            : []),
          { value: "issuer" as const, label: "Get one from an issuer", says: "The cluster obtains one for the host's name from the issuer you choose, and keeps it with the host." },
          { value: "certificate" as const, label: "Use a certificate the cluster has", says: "It must cover the host's name. It is kept when the host is removed." },
        ]}
        chosen={holds.way}
        choose={(way) => set(way === "issuer" ? { way, issuer: issuers.default } : way === "certificate" ? { way } : { way: "default" })}
      />
      {holds.way === "issuer" && (
        <Awaits loading={listed} waiting={<Skeleton shape="button" />}>
          {() => (
            <SelectField<IssuerName>
              label="Issuer"
              shape="menu"
              options={issuers.issuers.map((issuer) => ({
                value: issuer.name,
                label: issuer.name === issuers.default ? `${issuer.name} (default)` : issuer.name,
                says: kindOf(issuer),
              }))}
              chosen={holds.issuer}
              choose={(issuer) => set({ way: "issuer", issuer })}
            />
          )}
        </Awaits>
      )}
      {holds.way === "certificate" && (
        <Awaits loading={covering} waiting={<Skeleton shape="button" />}>
          {(value) => (
            <SelectField<CertificateId>
              label="Certificate"
              shape="menu"
              options={value.certificates.map((one) => ({ value: one.id, label: called(one, one.id), says: `${one.hostnames.join(", ")} · ${one.state}` }))}
              chosen={holds.certificate}
              choose={(certificate) => set({ way: "certificate", certificate })}
              hint={value.certificates.length === 0 ? "None of the cluster's certificates covers this name." : "Only certificates that cover the host's name are listed."}
            />
          )}
        </Awaits>
      )}
    </div>
  );
}

export function asked(way: CertificateWay): CertificateId | { issuer: IssuerName } | undefined {
  return way.way === "issuer" && way.issuer ? { issuer: way.issuer } : way.way === "certificate" ? way.certificate : undefined;
}
