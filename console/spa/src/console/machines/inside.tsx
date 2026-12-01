import type { Placed } from "@/api/types/cluster";
import type { Inside as Runs, SecretRef, UsesService } from "@/api/types/model";
import { Button } from "@/ui/button";
import { CopyText } from "@/ui/copy";
import { Details } from "@/ui/details";
import { Section } from "@/ui/section";
import { DataTable, type Column } from "@/ui/table";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { go } from "../places";
import { called } from "../words";
import { doing } from "./actions";

type Variable = [string, string | SecretRef];
type SecretFile = NonNullable<Runs["files"]>[number];

function ending(when: "stop" | "restart" | "restart-on-failure" | undefined): string {
  return when === "restart" ? "It starts again" : when === "restart-on-failure" ? "It starts again when it failed" : "The machine stops";
}

const variableId = ([name]: Variable) => name;
const fileId = (file: SecretFile) => file.path;
const serviceId = (uses: UsesService) => uses.service;
const nothingToAsk = () => {};

const variableColumns: Column<Variable>[] = [
  { heading: "Name", shows: ([name]) => name, sorts: ([name]) => name, waits: "word", mono: true },
  { heading: "Value", shows: ([, value]) => (typeof value === "string" ? value : `Secret ${value.name} of store ${value.store}`), waits: "line", mono: true },
];

const fileColumns: Column<SecretFile>[] = [
  { heading: "Path", shows: (file) => file.path, waits: "line", mono: true },
  { heading: "Secret", shows: (file) => `${file.secret.name} of store ${file.secret.store}`, waits: "word", mono: true },
  { heading: "Mode", shows: (file) => file.mode?.toString(8), waits: "number", mono: true },
  { heading: "Owner", shows: (file) => file.user, waits: "word", mono: true },
];

const serviceColumns: Column<UsesService>[] = [
  {
    heading: "Service",
    shows: (uses) => (
      <span className="-ml-m inline-flex">
        <Button emphasis="quiet" size="small" does={() => go({ at: "services", open: { guest: uses.service } })}>
          {uses.service}
        </Button>
      </span>
    ),
    waits: "word",
    mono: true,
  },
  { heading: "Config", shows: (uses) => uses.config !== undefined && <CopyText value={JSON.stringify(uses.config)} />, waits: "line", mono: true },
];

export function Inside({ machine }: { machine: Placed }) {
  const inside: Runs = machine.inside ?? {};
  const change = (form: "environment" | "services") => doing(machine.id, form, "inside");
  const envFrom = inside.envFrom ?? [];
  const stores = useKept(async () => (envFrom.length > 0 ? api.secret.listStores({}) : { stores: [] }), about.store, [envFrom.join("\n")]);
  const storeCalled = (id: string) => {
    const store = stores.state === "ready" ? stores.value.stores.find((one) => one.id === id) : undefined;
    return store ? called(store, store.id) : id;
  };

  return (
    <div className="flex flex-col">
      <Section title="Command" says="What the machine runs, with anything left out taken from its image. It is set when the machine is made.">
        <Details<Runs>
          of={inside}
          fields={{
            Command: (it) => it.command && <CopyText value={it.command.join(" ")} />,
            Arguments: (it) => it.args && it.args.length > 0 && <CopyText value={it.args.join(" ")} />,
            "Working directory": (it) => it.workdir,
            User: (it) => it.user,
            "When it ends": (it) => ending(it.whenItEnds),
            "Stop signal": (it) => it.stopSignal,
          }}
        />
      </Section>
      <Section
        title="Variables"
        says="Secrets are shown by name, never by value."
        actions={
          <Button size="small" does={() => change("environment")}>
            Change
          </Button>
        }
      >
        <div className="flex flex-col gap-s">
          <DataTable<Variable>
            rows={{ state: "ready", value: Object.entries(inside.env ?? {}) }}
            noun={["variable", "variables"]}
            id={variableId}
            order={{ by: "Name", going: "up" }}
            sort={nothingToAsk}
            columns={variableColumns}
            empty={{ title: "No variables of its own", says: "The command uses only the variables its image provides.", first: { label: "Add variables", does: () => change("environment") } }}
            again={nothingToAsk}
          />
          {envFrom.length > 0 && <p className="text-body text-text">{`Every secret of ${envFrom.map(storeCalled).join(", ")}`}</p>}
        </div>
      </Section>
      <Section
        title="Secret files"
        actions={
          <Button size="small" does={() => change("environment")}>
            Change
          </Button>
        }
      >
        <DataTable<SecretFile>
          rows={{ state: "ready", value: inside.files ?? [] }}
          noun={["file", "files"]}
          id={fileId}
          order={{ by: "Path", going: "up" }}
          sort={nothingToAsk}
          columns={fileColumns}
          empty={{ title: "No secret files", says: "Secrets can be written as files inside the machine, at paths you choose." }}
          again={nothingToAsk}
        />
      </Section>
      <Section
        title="Guest services"
        says="Services from the cluster's configuration that init runs inside this machine."
        actions={
          <Button size="small" does={() => change("services")}>
            Change
          </Button>
        }
      >
        <DataTable<UsesService>
          rows={{ state: "ready", value: inside.services ?? [] }}
          noun={["guest service", "guest services"]}
          id={serviceId}
          order={{ by: "Service", going: "up" }}
          sort={nothingToAsk}
          columns={serviceColumns}
          empty={{
            title: "No guest services",
            says: "A guest service is a program that runs inside the machine alongside its command. It is reached through virtax, so the machine does not need to open a port.",
            first: { label: "Add a guest service", does: () => change("services") },
          }}
          again={nothingToAsk}
        />
      </Section>
    </div>
  );
}
