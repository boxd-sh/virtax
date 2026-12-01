import { useState } from "react";
import type { Environment, SecretRef, SecretStore, StoreId } from "@/api/types/model";
import { AddButton, RemoveButton } from "@/ui/button";
import { PairsField } from "@/ui/pairs-field";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { useKept } from "../current";
import { about } from "../about";
import { SecretField } from "../secret-field";
import { called, counted } from "../words";

type Value = string | SecretRef;
type File = NonNullable<Environment["files"]>[number];

const unchosen: SecretRef = { store: "", name: "" };

function same(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function VariablesField({ holds, set }: { holds: Environment["env"]; set: (env: Environment["env"]) => void }) {
  const [pairs, setPairs] = useState<[string, Value][]>(() => Object.entries(holds ?? {}));
  if (!same(Object.fromEntries(pairs), holds ?? {})) setPairs(Object.entries(holds ?? {}));
  return (
    <PairsField<Value>
      label="Variables"
      holds={pairs}
      set={(next) => {
        setPairs(next);
        set(Object.fromEntries(next));
      }}
      named="Name"
      blank=""
      add="Add a variable"
      lay="stacked"
      beside={(now, change) => (
        <SelectField<"text" | "secret">
          label="From"
          shape="segments"
          options={[
            { value: "text", label: "Text" },
            { value: "secret", label: "Secret" },
          ]}
          chosen={typeof now === "string" ? "text" : "secret"}
          choose={(from) => change(from === "text" ? "" : unchosen)}
        />
      )}
      value={(now, change) =>
        typeof now === "string" ? <TextField label="Value" holds={now} set={change} mono /> : <SecretField label="Value" holds={now.store === "" ? undefined : now} set={(ref) => change(ref ?? "")} />
      }
      optional
    />
  );
}

function ModeField({ holds, set }: { holds: number | undefined; set: (mode: number | undefined) => void }) {
  const [typed, setTyped] = useState(holds === undefined ? "" : holds.toString(8));
  const read = (text: string) => (/^[0-7]+$/.test(text.trim()) ? parseInt(text.trim(), 8) : undefined);
  const now = read(typed);
  const unreadable = typed.trim() !== "" && now === undefined;
  if (!unreadable && now !== holds) setTyped(holds === undefined ? "" : holds.toString(8));
  return (
    <TextField
      label="Mode"
      holds={typed}
      set={(next) => {
        setTyped(next);
        set(read(next));
      }}
      example="0400"
      optional
      mono
      className="flex-1"
    />
  );
}

export function EnvironmentFields({ holds, set }: { holds: Environment; set: (next: Environment) => void }) {
  const listed = useKept(() => api.secret.listStores({}), about.store, []);
  const stores: SecretStore[] = listed.state === "ready" ? listed.value.stores : [];
  const files = holds.files ?? [];
  const chosen = holds.envFrom ?? [];
  const file = (at: number, next: File) => set({ ...holds, files: files.map((one, here) => (here === at ? next : one)) });
  return (
    <div className="flex flex-col gap-l">
      <Section level="part" title="Variables" says="Available to the command and to everything started inside the machine later, on top of the image's own variables. A variable can take its value from a secret; the value is never shown here.">
        <VariablesField holds={holds.env} set={(env) => set({ ...holds, env })} />
      </Section>
      <Section level="part" title="Every secret of a store" says="Every secret in the stores chosen here becomes a variable with the secret's name.">
        <div className="flex flex-col gap-s">
          <SelectField<StoreId>
            label="Add a store"
            shape="menu"
            options={stores.filter((store) => !chosen.includes(store.id)).map((store) => ({ value: store.id, label: called(store, store.id), says: counted(store.secrets.length, "secret", "secrets") }))}
            chosen={undefined}
            choose={(store) => store && set({ ...holds, envFrom: [...chosen, store] })}
            optional
          />
          {chosen.length > 0 && (
            <ul className="flex flex-col">
              {chosen.map((store) => {
                const known = stores.find((one) => one.id === store);
                return (
                  <li key={store} className="flex min-h-control items-center justify-between gap-m">
                    <span className="truncate text-body text-text">{known ? called(known, store) : store}</span>
                    <RemoveButton does={() => set({ ...holds, envFrom: chosen.filter((one) => one !== store) })} />
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </Section>
      <Section level="part" title="Secret files" says="Secrets written as files inside the machine.">
        <div className="flex flex-col gap-l">
          {files.length > 0 && (
            <ul className="flex flex-col gap-xl">
              {files.map((one, at) => (
                <li key={at} className="flex flex-wrap items-start gap-m">
                  <TextField label="Path" holds={one.path} set={(path) => file(at, { ...one, path })} example="/run/secrets/token" mono className="basis-full" />
                  <div className="basis-full">
                    <SecretField label="Secret" holds={one.secret.store === "" ? undefined : one.secret} set={(secret) => secret && file(at, { ...one, secret })} />
                  </div>
                  <ModeField holds={one.mode} set={(mode) => file(at, { ...one, mode })} />
                  <TextField label="Owner" holds={one.user ?? ""} set={(user) => file(at, { ...one, user: user || undefined })} example="root" optional mono className="flex-1" />
                  <div className="box-content flex h-control items-center self-start pt-5">
                    <RemoveButton does={() => set({ ...holds, files: files.filter((_, here) => here !== at) })} />
                  </div>
                </li>
              ))}
            </ul>
          )}
          <div>
            <AddButton does={() => set({ ...holds, files: [...files, { path: "", secret: unchosen }] })}>
              Add a secret file
            </AddButton>
          </div>
        </div>
      </Section>
    </div>
  );
}
