import { useLoading } from "@/ui/loading";
import { useState } from "react";
import type { GatewayId, SshKey } from "@/api/types/gateways";
import { Button } from "@/ui/button";
import { Callout } from "@/ui/callout";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Labels } from "@/ui/labels";
import { ActionMenu } from "@/ui/menu";
import { Moment } from "@/ui/moment";
import { Problem } from "@/ui/problem";
import { Section } from "@/ui/section";
import { Skeleton } from "@/ui/skeleton";
import { Sheet } from "@/ui/sheet";
import { StatusMark } from "@/ui/status";
import { DataTable, type Order } from "@/ui/table";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { Describe } from "../describe";
import { close, go } from "../places";
import { counted } from "../words";
import { from } from "./blocks-field";
import { gatewayActions, gatewayCalled, type GatewayForm } from "./gateway-actions";
import { GatewayAllow } from "./gateway-allow";
import { GatewayKey } from "./gateway-key";
import { GatewayPoint } from "./gateway-point";
import { machineCalled, useMachineNames } from "./machine-name";

export function GatewaySheet({ id, doing: opening }: { id: GatewayId; doing?: GatewayForm }) {
  useMachineNames();
  const gateway = useKept(() => api.gateway.get({ gateway: id }), about.gateway, [id]);
  const [doing, open] = useState<GatewayForm | undefined>(opening);
  const [selected, setSelected] = useState<SshKey[]>([]);
  const [order, setOrder] = useState<Order>({ by: "Made", going: "down" });
  const [typed, setTyped] = useState<string | undefined>(undefined);

  const held = useLoading(gateway);
  const waits = {
    phase: held.phase,
    waiting: (
      <Section title="Connect" says="Use any SSH client, from a computer that has the private key for one of the keys below. sftp, scp and port forwarding work the same way.">
        <Details of={undefined} fields={{ Address: () => "", Machine: () => "", "Answered by": () => "", "Host key": () => "", "Allowed from": () => "" }} />
      </Section>
    ),
  };
  if (held.face === undefined || held.face.state === "waiting" || gateway.state === "waiting") {
    return (
      <Sheet title="SSH gateway" id={<Skeleton shape="id" />} mark={<Skeleton shape="mark" />} breadth="wide" close={close} waits={waits}>
        {null}
      </Sheet>
    );
  }
  if (gateway.state === "failed") {
    return (
      <Sheet waits={waits} title="SSH gateway" breadth="wide" close={close}>
        <Callout tone="problem" title="This gateway could not be loaded">
          <Problem of={gateway.failure} />
        </Callout>
      </Sheet>
    );
  }
  const it = gateway.value;
  const name = gatewayCalled(it);
  const back = () => open(undefined);
  if (doing === "point") return <GatewayPoint gateway={it} done={back} />;
  if (doing === "allow") return <GatewayAllow gateway={it} done={back} />;
  if (doing === "authorize") return <GatewayKey gateway={it} done={back} />;
  if (doing === "describe") return <Describe thing={it} title={`Name, labels and tags of ${name}`} update={(as) => api.gateway.update({ gateway: it.id, ...as })} close={back} />;

  const user = typed ?? it.keys.flatMap((key) => key.users ?? [])[0] ?? "root";
  const line = `ssh -p ${it.port} ${user}@${it.address}`;
  const known = `[${it.address}]:${it.port} ${it.hostKey.key}`;
  const revoke = (key: SshKey) => api.gateway.revoke({ gateway: it.id, key: key.id });

  return (
    <Sheet
      waits={waits}
      title={name}
      id={<CopyText value={it.id} shorten />}
      mark={it.to === undefined ? <StatusMark tone="resting" label="points at nothing" /> : it.keys.length === 0 ? <StatusMark tone="warning" label="no keys yet" /> : <StatusMark tone="good" label="lets keys in" />}
      labels={Object.keys(it.labels ?? {}).length > 0 || (it.tags ?? []).length > 0 ? <Labels labels={it.labels} tags={it.tags} fit="all" /> : undefined}
      actions={
        <>
          <Button emphasis="primary" size="small" does={() => open("authorize")}>
            Add a key
          </Button>
          <ActionMenu actions={gatewayActions(it, open)} />
        </>
      }
      breadth="wide"
      close={close}
    >
      <Behind since={gateway.behind} />
      <div className="flex flex-col gap-xl">
        <Section title="Connect" says="Use any SSH client, from a computer that has the private key for one of the keys below. sftp, scp and port forwarding work the same way.">
          <div className="flex flex-col gap-m">
            <div className="max-w-[320px]">
              <TextField label="As the user inside the machine" holds={user} set={setTyped} hint="The key must allow this user, and the user must exist in the machine." mono />
            </div>
            <CopyText value={line} showing="block" />
          </div>
        </Section>
        <Section title="Host key" says="The gateway's own key. Your SSH client shows this fingerprint the first time it connects; check that the two match. The key stays the same for as long as the gateway exists, wherever it points.">
          <Details
            of={it.hostKey}
            fields={{
              Fingerprint: (key) => <CopyText value={key.fingerprint} />,
              "Public key": (key) => <CopyText value={key.key} shorten />,
              "For known_hosts": () => <CopyText value={known} showing="block" />,
            }}
          />
        </Section>
        <Section
          title="Where it is"
          actions={
            <Button size="small" does={() => open("point")}>
              Point elsewhere
            </Button>
          }
        >
          <div className="flex flex-col gap-m">
            <Details
              of={it}
              fields={{
                Address: (one) => <CopyText value={`${one.address}:${one.port}`} />,
                Machine: (one) =>
                  one.to ? (
                    <Button emphasis="quiet" size="small" does={() => go({ at: "machines", open: one.to, tab: "reach" })}>
                      {machineCalled(one.to)}
                    </Button>
                  ) : (
                    "Nothing: every sign-in is refused until it points at a machine"
                  ),
                "Answered by": (one) => (
                  <Button emphasis="quiet" size="small" does={() => go({ at: "nodes", open: one.held })}>
                    {one.held}
                  </Button>
                ),
                Range: (one) => (
                  <Button emphasis="quiet" size="small" does={() => go({ at: "ranges", open: one.range })}>
                    {one.range}
                  </Button>
                ),
                Made: (one) => <Moment at={new Date(one.made)} form="date" />,
              }}
            />
            <p className="text-small text-muted">A machine that is hibernated, stopped or paused refuses the sign-in.</p>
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
          <div className="flex flex-col gap-xs">
            <p className="text-body text-text">{from(it.from)}</p>
            <p className="text-small text-muted">Clients from any other address get no response.</p>
          </div>
        </Section>
        <Section
          title="Keys"
          says="Only these keys can sign in. Passwords are never accepted."
          actions={
            <Button size="small" does={() => open("authorize")}>
              Add a key
            </Button>
          }
        >
          <DataTable<SshKey>
            rows={{ state: "ready", value: it.keys }}
            noun={["key", "keys"]}
            id={(key) => key.id}
            order={order}
            sort={setOrder}
            columns={[
              { heading: "Name", shows: (key) => key.name ?? "No name", sorts: (key) => key.name ?? "", waits: "word" },
              { heading: "Fingerprint", shows: (key) => <CopyText value={key.fingerprint} shorten />, waits: "id", mono: true },
              { heading: "May sign in as", shows: (key) => (key.users && key.users.length > 0 ? key.users.join(", ") : "Any user"), waits: "word", mono: true },
              { heading: "Made", shows: (key) => <Moment at={new Date(key.made)} form="ago" />, sorts: (key) => key.made, waits: "word" },
              { heading: "Labels", shows: (key) => <Labels labels={key.labels} tags={key.tags} />, waits: "chips" },
            ]}
            actions={(key) => [
              {
                label: "Revoke",
                emphasis: "danger",
                does: () => revoke(key),
                asks: { title: `Revoke ${key.name ?? key.fingerprint}?`, says: "The key can no longer sign in at this gateway, and the sessions it opened are ended.", confirm: "Revoke key" },
                done: `Revoked ${key.name ?? key.fingerprint}`,
              },
            ]}
            each={[
              {
                label: "Revoke",
                emphasis: "danger",
                each: revoke,
                asks: (count) => ({
                  title: `Revoke ${counted(count, "key", "keys")}?`,
                  says: "They can no longer sign in at this gateway, and the sessions they opened are ended.",
                  confirm: `Revoke ${counted(count, "key", "keys")}`,
                }),
                done: (count) => `Revoked ${counted(count, "key", "keys")}`,
              },
            ]}
            selected={selected}
            select={setSelected}
            empty={{
              title: "No keys yet",
              says: "Nobody can sign in until a key is added. Add the public key of a person or a program, such as the line in ~/.ssh/id_ed25519.pub.",
              first: { label: "Add a key", does: () => open("authorize") },
            }}
            again={gateway.again}
          />
        </Section>
      </div>
    </Sheet>
  );
}
