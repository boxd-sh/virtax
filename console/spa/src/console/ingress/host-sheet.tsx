import { useLoading } from "@/ui/loading";
import { useEffect, useState } from "react";
import type { HostId } from "@/api/types/names";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { settled, useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { CertificateMark, HostMark } from "../marks";
import { close, go, type Place } from "../places";
import { called } from "../words";

export function described(thing: { labels?: Record<string, string>; tags?: string[] }): boolean {
  return Object.keys(thing.labels ?? {}).length > 0 || (thing.tags ?? []).length > 0;
}
import { from } from "./blocks-field";
import { hostActions, type HostForm } from "./host-actions";
import { HostAllow } from "./host-allow";
import { HostCertify } from "./host-certify";
import { HostPoint } from "./host-point";
import { machineCalled, useMachineNames } from "./machine-name";
import { modeOf, modes } from "./modes";

let opening: { id: HostId; form: HostForm } | undefined;

export function openWith(id: HostId, form: HostForm, place: Extract<Place, { at: "hosts" }>): void {
  opening = { id, form };
  go({ ...place, open: id });
}

function taken(id: HostId): HostForm | undefined {
  const form = opening?.id === id ? opening.form : undefined;
  opening = undefined;
  return form;
}

export function HostSheet({ id }: { id: HostId }) {
  const host = useKept(() => api.host.get({ host: id }), about.host, [id]);
  const [doing, open] = useState<HostForm | undefined>(() => taken(id));
  const it = host.state === "ready" ? host.value : undefined;
  const certificateId = it && it.mode !== "pass" ? it.certificate : undefined;
  const certificate = useKept(
    () => (certificateId === undefined ? Promise.resolve(undefined) : api.certificate.get({ certificate: certificateId })),
    about.certificate,
    [certificateId],
  );
  useMachineNames();

  const waitingFor = it && !it.ready ? it.id : undefined;
  useEffect(() => {
    if (waitingFor !== undefined) settled(() => api.host.ready({ host: waitingFor }));
  }, [waitingFor]);

  const held = useLoading(host);
  const waits = {
    phase: held.phase,
    waiting: (
      <Section title="The name">
        <Details of={undefined} fields={{ "Name in DNS": () => "", Mode: () => "", "Points at": () => "", Certificate: () => "", "Allowed from": () => "" }} />
      </Section>
    ),
  };
  if (held.face === undefined || held.face.state === "waiting" || host.state === "waiting") {
    return (
      <Sheet title="Host" id={<Skeleton shape="id" />} mark={<Skeleton shape="mark" />} close={close} waits={waits}>
        {null}
      </Sheet>
    );
  }
  if (host.state === "failed") {
    return (
      <Sheet waits={waits} title="Host" close={close}>
        <Callout tone="problem" title="This host could not be loaded">
          <Problem of={host.failure} />
        </Callout>
      </Sheet>
    );
  }
  const one = host.value;
  const back = () => open(undefined);

  if (doing === "point") return <HostPoint host={one} done={back} />;
  if (doing === "certify") return <HostCertify host={one} done={back} />;
  if (doing === "allow") return <HostAllow host={one} done={back} />;
  if (doing === "describe") return <Describe thing={one} title={`Name, labels and tags of ${one.hostname}`} update={(as) => api.host.update({ host: one.id, ...as })} close={back} />;

  const shown = certificate.state === "ready" ? certificate.value : undefined;

  return (
    <Sheet
      waits={waits}
      title={`${one.name ?? one.hostname}`}
      id={<CopyText value={one.id} shorten />}
      mark={<HostMark host={one} />}
      labels={described(one) && <Labels labels={one.labels} tags={one.tags} fit="all" />}
      actions={<ActionMenu actions={hostActions(one, open)} />}
      close={close}
    >
      <div className="flex flex-col gap-xl">
        {!one.resolves && one.dns.by === "owner" && (
          <Callout tone="warning" title="Point the name at the cluster">
            <div className="flex flex-col gap-s">
              <p>{`${one.hostname} is not in one of the cluster's zones. Point it here with an address record for each of these:`}</p>
              {one.dns.addresses.map((address) => (
                <CopyText key={address} value={address} showing="block" />
              ))}
              <p>The host is ready once the name resolves here and its certificate, if it needs one, is issued.</p>
            </div>
          </Callout>
        )}
        {!one.resolves && one.dns.by === "cluster" && (
          <Callout tone="note" title="Its zone is not handed to the cluster yet">
            <p>The cluster keeps this record, but its zone is not handed over yet. Hand the zone over on its page.</p>
          </Callout>
        )}
        {one.resolves && !one.ready && (
          <Callout tone="note" title="Waiting for its certificate">
            <p>The name resolves to the addresses for hosts. The host is ready once its certificate has been issued.</p>
          </Callout>
        )}
        <Section title="The name">
          <Details
            of={one}
            fields={{
              "Name in DNS": (that) => <CopyText value={that.hostname} />,
              Mode: (that) => (
                <div className="flex flex-col gap-hair">
                  <span>{modes[modeOf(that.mode)].label}</span>
                  <span className="text-small text-muted">{modes[modeOf(that.mode)].says}</span>
                </div>
              ),
              DNS: (that) => {
                const dns = that.dns;
                return dns.by === "cluster" ? (
                  <div className="-ml-m">
                    <Button emphasis="quiet" size="small" does={() => go({ at: "zones", open: dns.zone })}>
                      Kept by the cluster, in its zone
                    </Button>
                  </div>
                ) : (
                  "Kept by whoever owns the name"
                );
              },
            }}
          />
        </Section>
        <Section
          title="Where it sends connections"
          actions={
            <Button size="small" does={() => open("point")}>
              Point elsewhere
            </Button>
          }
        >
          <div className="flex flex-col gap-s">
            {one.to === undefined && (
              <Callout tone="note" title="It points at nothing">
                <p>Its machine was removed. Point it at another machine.</p>
              </Callout>
            )}
            {one.to !== undefined && (
              <Details
                of={one.to}
                fields={{
                  Machine: (to) => (
                    <div className="-ml-m">
                      <Button emphasis="quiet" size="small" does={() => go({ at: "machines", open: to.machine, tab: "overview" })}>
                        {machineCalled(to.machine)}
                      </Button>
                    </div>
                  ),
                  Port: (to) => to.port,
                  "PROXY header": () => (one.proxyProtocol ? "Sent at the start of each connection" : "Not sent"),
                }}
              />
            )}
            <p className="text-small text-muted">
              {one.mode === "http"
                ? "The machine sees the cluster's address; the caller's is in X-Forwarded-For. If it does not answer, callers get a 502."
                : "The machine sees the cluster's address unless the PROXY header is sent. If it does not answer, connections are closed."}
            </p>
          </div>
        </Section>
        <Section
          title="Certificate"
          actions={
            one.mode !== "pass" && (
              <Button size="small" does={() => open("certify")}>
                Change
              </Button>
            )
          }
        >
          {one.mode === "pass" ? (
            <p>None: the machine ends TLS with its own certificate.</p>
          ) : shown ? (
            <div className="-ml-m flex items-center gap-s">
              <Button emphasis="quiet" size="small" does={() => go({ at: "certificates", open: shown.id })}>
                {called(shown, shown.id)}
              </Button>
              <CertificateMark certificate={shown} />
            </div>
          ) : (
            <Skeleton shape="word" />
          )}
        </Section>
        <Section
          title="Who may connect"
          actions={
            <Button size="small" does={() => open("allow")}>
              Change
            </Button>
          }
        >
          <p>{from(one.from)}</p>
        </Section>
      </div>
    </Sheet>
  );
}
