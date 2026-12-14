import type { Person } from "@/api/types/access";
import { failed } from "@/kit/failure";
import { fadeLength, fadesIn } from "@/ui/gives-way";
import { useLoading } from "@/ui/loading";
import { Banner } from "@/ui/banner";
import { Frame, type Choosing, type Group } from "@/ui/frame";
import { Skeleton } from "@/ui/skeleton";
import { StatusMark } from "@/ui/status";
import { useEffect, useState } from "react";
import { Approve } from "./access/approve";
import { Keys } from "./access/keys";
import { SignIn, coming } from "./access/sign-in";
import { Events } from "./cluster/events";
import { License, nag } from "./cluster/license";
import { Nodes } from "./cluster/nodes";
import { Services } from "./cluster/services";
import { Storage } from "./cluster/storage";
import { api, asked } from "./console";
import { follow, useKept } from "./current";
import { Disks } from "./disks/disks";
import { Certificates } from "./ingress/certificates";
import { Gateways } from "./ingress/gateways";
import { Hosts } from "./ingress/hosts";
import { Issuers } from "./ingress/issuers";
import { Ports } from "./ingress/ports";
import { Ranges } from "./ingress/ranges";
import { Zones } from "./ingress/zones";
import { Machines } from "./machines/machines";
import { Networks } from "./networks/networks";
import { go, useHere, type At } from "./places";
import { Points } from "./points/points";
import { Credentials } from "./registries/credentials";
import { Stores } from "./secrets/stores";

const words: Record<At, string> = {
  machines: "Machines",
  disks: "Disks",
  networks: "Networks",
  points: "Points",
  ports: "Public ports",
  gateways: "SSH gateways",
  hosts: "Hosts",
  zones: "Zones",
  certificates: "Certificates",
  ranges: "Ranges",
  issuers: "Issuers",
  secrets: "Secrets",
  credentials: "Registry credentials",
  nodes: "Nodes",
  storage: "Storage",
  services: "Services",
  events: "Events",
  license: "License",
  keys: "API keys",
  approve: "Approve a program",
};

function useLook(): [Choosing, (look: Choosing) => void] {
  const [look, setLook] = useState<Choosing>(() => {
    const kept = localStorage.getItem("virtax.look");
    return kept === "light" || kept === "dark" ? kept : "system";
  });
  useEffect(() => {
    const system = window.matchMedia("(prefers-color-scheme: dark)");
    const apply = () => {
      const dark = look === "dark" || (look === "system" && system.matches);
      document.documentElement.classList.toggle("dark", dark);
    };
    apply();
    system.addEventListener("change", apply);
    return () => system.removeEventListener("change", apply);
  }, [look]);
  return [
    look,
    (next) => {
      localStorage.setItem("virtax.look", next);
      setLook(next);
    },
  ];
}

function NoLeader() {
  const [leads, setLeads] = useState<boolean | undefined>(undefined);
  useEffect(() => {
    let connection: { close: () => void } | undefined;
    let stopped = false;
    const open = () => {
      connection = api.cluster.leadership({}).open({
        item: (item) => {
          if (!failed(item)) setLeads(item.leader !== undefined);
        },
        end: () => {
          setLeads(false);
          if (!stopped) window.setTimeout(open, 2000);
        },
      });
    };
    open();
    return () => {
      stopped = true;
      connection?.close();
    };
  }, []);
  return leads === false ? <StatusMark tone="bad" label="No leader" /> : null;
}

function Nag() {
  const stands = useKept(() => api.license.get({}), [], []);
  const nagging = stands.state === "ready" ? nag(stands.value) : undefined;
  return nagging ? <Banner tone={nagging.tone} says={nagging.says} leads={nagging.leads} go={() => go({ at: "license" })} /> : null;
}

function useTried(): boolean {
  const [tried, setTried] = useState(false);
  useEffect(() => {
    void asked.proving().then((answer) => setTried(!failed(answer) && answer.proving === "key"));
  }, []);
  return tried;
}

export function Console() {
  const [signedOut, setSignedOut] = useState(false);
  const tried = useTried();
  const me = useKept(() => api.access.me({}), [], [signedOut]);
  const held = useLoading(me);
  const here = useHere();
  const [look, setLook] = useLook();
  const lapsed = me.lately?.failure === "forbidden" && me.lately.reason === "the call does not prove who is calling";
  const signedIn = me.state === "ready" && !signedOut && !lapsed;

  useEffect(() => {
    if (signedIn) follow();
  }, [signedIn]);

  if (coming()) return <SignIn />;
  if (held.face === undefined || held.face.state === "waiting" || me.state === "waiting") {
    return (
      <div className="flex h-full items-center justify-center bg-canvas">
        <div className={held.face === undefined ? "invisible w-64" : "w-64"}>
          <Skeleton shape="box" />
        </div>
      </div>
    );
  }
  if (me.state === "failed" || signedOut || lapsed) return <SignIn />;

  const place = (at: At) => ({ label: words[at], current: here.at === at, go: () => go({ at } as never) });
  const groups: Group[] = [
    { places: [place("machines"), place("disks"), place("networks"), place("points")] },
    { heading: "From outside", places: [place("ports"), place("gateways"), place("hosts"), place("zones"), place("certificates"), place("ranges"), place("issuers")] },
    { heading: "Secrets", places: [place("secrets"), place("credentials")] },
    { heading: "Cluster", places: [place("nodes"), place("storage"), place("services"), place("events"), place("license")] },
    { heading: "You", places: [place("keys")] },
  ];
  const person: Person = me.value.person.email === "" && !me.value.person.name ? { ...me.value.person, email: me.value.person.id } : me.value.person;

  return (
    <div className={held.leaving ? `h-full ${fadesIn}` : "h-full"} style={held.leaving ? fadeLength : undefined}>
      <Frame
        title={`${words[here.at]} · virtax`}
        groups={groups}
        above={<Nag />}
        top={<NoLeader />}
        warning={
          tried
            ? {
                title: "Trial mode",
                says: "This console has no sign-in. Anyone who can open it acts as the operator, using the API key the console was started with.",
              }
            : undefined
        }
        person={person}
        look={look}
        setLook={setLook}
        signOut={async () => {
          await asked.signOut();
          setSignedOut(true);
          window.location.reload();
        }}
      >
        {here.at === "machines" && <Machines place={here} />}
        {here.at === "disks" && <Disks place={here} />}
        {here.at === "networks" && <Networks place={here} />}
        {here.at === "points" && <Points place={here} />}
        {here.at === "ports" && <Ports place={here} />}
        {here.at === "gateways" && <Gateways place={here} />}
        {here.at === "hosts" && <Hosts place={here} />}
        {here.at === "zones" && <Zones place={here} />}
        {here.at === "certificates" && <Certificates place={here} />}
        {here.at === "ranges" && <Ranges place={here} />}
        {here.at === "issuers" && <Issuers place={here} />}
        {here.at === "secrets" && <Stores place={here} />}
        {here.at === "credentials" && <Credentials place={here} />}
        {here.at === "nodes" && <Nodes place={here} />}
        {here.at === "storage" && <Storage />}
        {here.at === "services" && <Services place={here} />}
        {here.at === "events" && <Events place={here} />}
        {here.at === "license" && <License />}
        {here.at === "keys" && <Keys place={here} />}
        {here.at === "approve" && <Approve place={here} />}
      </Frame>
    </div>
  );
}
