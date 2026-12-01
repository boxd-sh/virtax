import { useState } from "react";
import type { Placed } from "@/api/types/cluster";
import type { Gateway } from "@/api/types/gateways";
import type { PublicPort } from "@/api/types/ingress";
import type { Host } from "@/api/types/names";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Section } from "@/ui/section";
import { DataTable, type Column } from "@/ui/table";
import { api } from "../console";
import { Behind, useKept } from "../current";
import { about } from "../about";
import { forEachGateway, gatewayActions } from "../ingress/gateway-actions";
import { forEachHost } from "../ingress/host-actions";
import { forEachPort } from "../ingress/port-actions";
import { HostMark } from "../marks";
import { go } from "../places";
import { counted } from "../words";

const portId = (port: PublicPort) => port.id;
const gatewayId = (gateway: Gateway) => gateway.id;
const hostId = (host: Host) => host.id;
const inTheirOrder = () => {};

const portColumns: Column<PublicPort>[] = [
  { heading: "Outside", shows: (port) => <CopyText value={`${port.address}:${port.port}`} />, waits: "id", mono: true },
  { heading: "Protocol", shows: (port) => port.protocol.toUpperCase(), waits: "word" },
  { heading: "To", shows: (port) => port.to && `${port.to.net} port ${port.to.port}`, waits: "word", mono: true },
  { heading: "Who may reach it", shows: (port) => (port.from ? port.from.join(", ") : "Everyone"), waits: "word", mono: true },
];

const gatewayColumns: Column<Gateway>[] = [
  { heading: "Address", shows: (gateway) => <CopyText value={`${gateway.address}:${gateway.port}`} />, waits: "id", mono: true },
  { heading: "Connect with", shows: (gateway) => <CopyText value={`ssh -p ${gateway.port} USER@${gateway.address}`} />, waits: "line", mono: true },
  { heading: "Keys", shows: (gateway) => (gateway.keys.length === 0 ? "None: nobody can sign in" : counted(gateway.keys.length, "key", "keys")), waits: "number" },
  { heading: "Who may reach it", shows: (gateway) => (gateway.from ? gateway.from.join(", ") : "Everyone"), waits: "word", mono: true },
];

const hostColumns: Column<Host>[] = [
  { heading: "Name in DNS", shows: (host) => <CopyText value={host.hostname} />, waits: "id", mono: true },
  { heading: "State", shows: (host) => <HostMark host={host} />, waits: "mark" },
  { heading: "Mode", shows: (host) => host.mode, waits: "word" },
  { heading: "To port", shows: (host) => host.to.port, waits: "number", align: "end" },
];

function byAddress<Row extends { address: string; port: number }>(rows: Row[]): Row[] {
  return [...rows].sort((a, b) => a.address.localeCompare(b.address, undefined, { numeric: true }) || a.port - b.port);
}

export function Reach({ machine }: { machine: Placed }) {
  const ports = useKept(() => api.port.list({ machine: machine.id }), about.port, [machine.id]);
  const gateways = useKept(() => api.gateway.list({ machine: machine.id }), about.gateway, [machine.id]);
  const hosts = useKept(() => api.host.list({ machine: machine.id }), about.host, [machine.id]);
  const [selectedPorts, setSelectedPorts] = useState<PublicPort[]>([]);
  const [selectedGateways, setSelectedGateways] = useState<Gateway[]>([]);
  const [selectedHosts, setSelectedHosts] = useState<Host[]>([]);
  const efi = machine.shape.kind === "efi";
  const newPort = () => go({ at: "ports", open: { new: { machine: machine.id } } });
  const newGateway = () => go({ at: "gateways", open: { new: { machine: machine.id } } });
  const newHost = () => go({ at: "hosts", open: { new: { machine: machine.id } } });

  return (
    <div className="flex flex-col">
      <Section
        title="Public ports"
        says="Ports on outside addresses that forward traffic to this machine. The machine sees each caller's own address."
        actions={
          <Button size="small" does={newPort}>
            Give it a public port
          </Button>
        }
      >
        <Behind since={ports.behind} />
        <DataTable<PublicPort>
          rows={ports.state === "ready" ? { state: "ready", value: byAddress(ports.value.ports) } : ports}
          noun={["public port", "public ports"]}
          id={portId}
          order={{ by: "Outside", going: "up" }}
          sort={inTheirOrder}
          columns={portColumns}
          open={(port) => go({ at: "ports", open: port.id })}
          each={forEachPort}
          selected={selectedPorts}
          select={setSelectedPorts}
          empty={{
            title: "No public ports",
            says: "Nothing from the outside can reach this machine through a port of its own. A public port gives it one, on an outside address shared with others.",
            first: { label: "Give it a public port", does: newPort },
          }}
          again={ports.again}
        />
      </Section>
      <Section
        title="SSH gateways"
        says="Ports where the cluster answers SSH for this machine: shell, commands, sftp, scp and port forwarding. The machine needs no SSH server inside and no net."
        actions={
          <Button size="small" does={newGateway} off={efi && "Not available for an efi machine: no part of virtax runs inside it"}>
            Give it an SSH gateway
          </Button>
        }
      >
        <Behind since={gateways.behind} />
        <DataTable<Gateway>
          rows={gateways.state === "ready" ? { state: "ready", value: byAddress(gateways.value.gateways) } : gateways}
          noun={["gateway", "gateways"]}
          id={gatewayId}
          order={{ by: "Address", going: "up" }}
          sort={inTheirOrder}
          columns={gatewayColumns}
          open={(gateway) => go({ at: "gateways", open: gateway.id })}
          each={forEachGateway}
          selected={selectedGateways}
          select={setSelectedGateways}
          actions={(gateway) => gatewayActions(gateway, () => go({ at: "gateways", open: gateway.id }))}
          empty={
            efi
              ? { title: "No SSH gateways", says: "An efi machine cannot have an SSH gateway, because no part of virtax runs inside it. It can be reached through its serial console and its nets." }
              : {
                  title: "No SSH gateways",
                  says: "Nobody can reach this machine over SSH yet. A gateway lets anyone with one of its keys sign in with any SSH client, without an SSH server inside the machine.",
                  first: { label: "Give it an SSH gateway", does: newGateway },
                }
          }
          again={gateways.again}
        />
      </Section>
      <Section
        title="Hosts"
        says="DNS names that reach this machine on ports 80 and 443, through the address of its first net."
        actions={
          <Button size="small" does={newHost}>
            Give it a host
          </Button>
        }
      >
        <Behind since={hosts.behind} />
        <DataTable<Host>
          rows={hosts.state === "ready" ? { state: "ready", value: [...hosts.value.hosts].sort((a, b) => a.hostname.localeCompare(b.hostname)) } : hosts}
          noun={["host", "hosts"]}
          id={hostId}
          order={{ by: "Name in DNS", going: "up" }}
          sort={inTheirOrder}
          columns={hostColumns}
          open={(host) => go({ at: "hosts", open: host.id })}
          each={forEachHost}
          selected={selectedHosts}
          select={setSelectedHosts}
          empty={{
            title: "No hosts",
            says: "A host gives the machine a DNS name, such as app.example.com, with a certificate the cluster obtains for it.",
            first: { label: "Give it a host", does: newHost },
          }}
          again={hosts.again}
        />
      </Section>
    </div>
  );
}
