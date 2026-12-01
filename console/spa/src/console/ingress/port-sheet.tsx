import { useLoading } from "@/ui/loading";
import { useState } from "react";
import type { PortId } from "@/api/types/ingress";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Skeleton } from "@/ui/skeleton";
import { Sheet } from "@/ui/sheet";
import { StatusMark } from "@/ui/status";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { close, go } from "../places";
import { from } from "./blocks-field";
import { machineCalled, useMachineNames } from "./machine-name";
import { portActions, portCalled, type PortForm } from "./port-actions";
import { PortAllow } from "./port-allow";
import { PortPoint } from "./port-point";

export function PortSheet({ id, doing: opening }: { id: PortId; doing?: PortForm }) {
  useMachineNames();
  const port = useKept(() => api.port.get({ port: id }), about.port, [id]);
  const [doing, open] = useState<PortForm | undefined>(opening);

  const held = useLoading(port);
  const waits = {
    phase: held.phase,
    waiting: (
      <Section title="Where it is">
        <Details of={undefined} fields={{ Address: () => "", Protocol: () => "", "Points at": () => "", "Allowed from": () => "", Range: () => "" }} />
      </Section>
    ),
  };
  if (held.face === undefined || held.face.state === "waiting" || port.state === "waiting") {
    return (
      <Sheet title="Public port" id={<Skeleton shape="id" />} mark={<Skeleton shape="mark" />} close={close} waits={waits}>
        {null}
      </Sheet>
    );
  }
  if (port.state === "failed") {
    return (
      <Sheet waits={waits} title="Public port" close={close}>
        <Callout tone="problem" title="This public port could not be loaded">
          <Problem of={port.failure} />
        </Callout>
      </Sheet>
    );
  }
  const it = port.value;
  const back = () => open(undefined);
  if (doing === "point") return <PortPoint port={it} done={back} />;
  if (doing === "allow") return <PortAllow port={it} done={back} />;
  if (doing === "describe") return <Describe thing={it} title={`Name, labels and tags of ${portCalled(it)}`} update={(as) => api.port.update({ port: it.id, ...as })} close={back} />;

  return (
    <Sheet
      waits={waits}
      title={portCalled(it)}
      id={<CopyText value={it.id} shorten />}
      mark={it.to ? <StatusMark tone="good" label="pointing at a machine" /> : <StatusMark tone="resting" label="pointing at nothing" />}
      labels={Object.keys(it.labels ?? {}).length > 0 || (it.tags ?? []).length > 0 ? <Labels labels={it.labels} tags={it.tags} fit="all" /> : undefined}
      actions={<ActionMenu actions={portActions(it, open)} />}
      close={close}
    >
      <Behind since={port.behind} />
      <div className="flex flex-col gap-xl">
        <Section title="Where it is">
          <Details
            of={it}
            fields={{
              Address: (one) => <CopyText value={`${one.address}:${one.port}`} />,
              Protocol: (one) => (one.protocol === "tcp" ? "TCP" : "UDP"),
              Range: (one) => (
                <Button emphasis="quiet" size="small" does={() => go({ at: "ranges", open: one.range })}>
                  {one.range}
                </Button>
              ),
            }}
          />
        </Section>
        <Section
          title="Where it sends what arrives"
          actions={
            <Button size="small" does={() => open("point")}>
              Point elsewhere
            </Button>
          }
        >
          <div className="flex flex-col gap-m">
            {it.to ? (
              <Details
                of={it.to}
                fields={{
                  Machine: (to) => (
                    <Button emphasis="quiet" size="small" does={() => go({ at: "machines", open: to.machine, tab: "overview" })}>
                      {machineCalled(to.machine)}
                    </Button>
                  ),
                  Net: (to) => to.net,
                  Port: (to) => to.port,
                }}
              />
            ) : (
              <p className="text-body text-text">Nowhere: incoming traffic is dropped until the port points at a machine.</p>
            )}
            <p className="text-small text-muted">The machine sees each caller's own address. While the machine is not running, incoming traffic is dropped.</p>
          </div>
        </Section>
        <Section
          title="Who may connect"
          actions={
            <Button size="small" does={() => open("allow")}>
              Change
            </Button>
          }
        >
          <p className="text-body text-text">{from(it.from)}</p>
        </Section>
      </div>
    </Sheet>
  );
}
