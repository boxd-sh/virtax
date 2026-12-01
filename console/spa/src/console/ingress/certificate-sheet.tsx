import { useEffect, useState } from "react";
import type { CertificateId } from "@/api/types/certificates";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Moment } from "@/ui/moment";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { settled, useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { CertificateMark, HostMark } from "../marks";
import { close, go, type Place } from "../places";
import { called } from "../words";
import { certificateActions } from "./certificate-actions";
import { described } from "./host-sheet";

let opening: CertificateId | undefined;

export function openDescribing(id: CertificateId, place: Extract<Place, { at: "certificates" }>): void {
  opening = id;
  go({ ...place, open: id });
}

function taken(id: CertificateId): boolean {
  const describing = opening === id;
  opening = undefined;
  return describing;
}

export function CertificateSheet({ id }: { id: CertificateId }) {
  const certificate = useKept(() => api.certificate.get({ certificate: id }), about.certificate, [id]);
  const hosts = useKept(() => api.host.list({ certificate: id }), about.host, [id]);
  const [describing, setDescribing] = useState(() => taken(id));
  const it = certificate.state === "ready" ? certificate.value : undefined;

  const pending = it?.state === "pending" ? it.id : undefined;
  useEffect(() => {
    if (pending !== undefined) settled(() => api.certificate.ready({ certificate: pending }));
  }, [pending]);

  if (certificate.state === "failed") {
    return (
      <Sheet title="Certificate" close={close}>
        <Callout tone="problem" title="This certificate could not be loaded">
          <Problem of={certificate.failure} />
        </Callout>
      </Sheet>
    );
  }
  if (it && describing) {
    return <Describe thing={it} title={`Name, labels and tags of ${called(it, it.id)}`} update={(as) => api.certificate.update({ certificate: it.id, ...as })} close={() => setDescribing(false)} />;
  }

  return (
    <Sheet
      title={it ? called(it, it.id) : "Certificate"}
      id={it && <CopyText value={it.id} shorten />}
      mark={it && <CertificateMark certificate={it} />}
      labels={it && described(it) && <Labels labels={it.labels} tags={it.tags} fit="all" />}
      actions={it && <ActionMenu actions={certificateActions(it, () => setDescribing(true))} />}
      close={close}
    >
      <div className="flex flex-col gap-xl">
        {it?.state === "failed" && (
          <Callout tone="problem" title="The issuer refused the certificate">
            <p>{it.why ?? "The issuer gave no reason."}</p>
          </Callout>
        )}
        {it?.state === "expired" && (
          <Callout tone="problem" title="It has expired">
            <p>It expired before a new one was issued.</p>
          </Callout>
        )}
        <Section title="The certificate">
          <Details
            of={it}
            fields={{
              Names: (one) => (
                <ul className="flex flex-col gap-hair">
                  {one.hostnames.map((name) => (
                    <li key={name}>
                      <CopyText value={name} />
                    </li>
                  ))}
                </ul>
              ),
              Expires: (one) => <Moment at={one.expires === undefined ? undefined : new Date(one.expires)} form="date" />,
              From: (one) => {
                const source = one.source;
                return source.kind === "issuer" ? (
                  <div className="flex flex-col items-start gap-xs">
                    <div className="-ml-m">
                      <Button emphasis="quiet" size="small" does={() => go({ at: "issuers", open: source.issuer })}>
                        {source.issuer}
                      </Button>
                    </div>
                    <span className="text-small text-muted">The cluster renews it before it expires.</span>
                  </div>
                ) : (
                  <div className="flex flex-col items-start gap-xs">
                    <div className="-ml-m">
                      <Button emphasis="quiet" size="small" does={() => go({ at: "secrets", open: source.certificate.store })}>
                        {`Made elsewhere: the secrets ${source.certificate.name} and ${source.key.name}`}
                      </Button>
                    </div>
                    <span className="text-small text-muted">The cluster never changes it. To renew it, set the two secrets again; hosts use the new certificate from then on.</span>
                  </div>
                );
              },
            }}
          />
        </Section>
        <Section title="Hosts that use it">
          <Awaits
            loading={hosts}
            waiting={
              <div className="flex flex-col gap-s">
                <Skeleton shape="line" />
                <Skeleton shape="line" />
                <Skeleton shape="line" />
              </div>
            }
            failed={(failure) => <Problem of={failure} />}
          >
            {(value) =>
              value.hosts.length === 0 ? (
                <p className="text-muted">No host uses it, so it can be removed.</p>
              ) : (
                <ul className="flex flex-col gap-xs">
                  {value.hosts.map((host) => (
                    <li key={host.id} className="-ml-m flex items-center gap-s">
                      <Button emphasis="quiet" size="small" does={() => go({ at: "hosts", open: host.id })}>
                        {host.hostname}
                      </Button>
                      <HostMark host={host} />
                    </li>
                  ))}
                </ul>
              )
            }
          </Awaits>
        </Section>
      </div>
    </Sheet>
  );
}
