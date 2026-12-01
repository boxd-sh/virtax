import { useEffect, useState } from "react";
import type { AddressBlock } from "@/api/types/ingress";
import type { MachineId } from "@/api/types/machine";
import type { Described } from "@/api/types/model";
import type { Mode } from "@/api/types/names";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { SwitchField } from "@/ui/switch-field";
import { TextField } from "@/ui/text-field";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go } from "../places";
import { BlocksField, blocksOf } from "./blocks-field";
import { asked, CertificateChoice, useIssuers, type CertificateWay } from "./certificate-choice";
import { targetOf } from "./host-point";
import { modes } from "./modes";
import { MachinePortField, type Aim } from "./target-field";

export function NewHost({ machine }: { machine?: MachineId }) {
  const issuers = useIssuers();
  const [hostname, setHostname] = useState("");
  const [mode, setMode] = useState<Mode>("http");
  const [aim, setAim] = useState<Aim>({ machine });
  const [way, setWay] = useState<CertificateWay>({ way: "default" });
  const [blocks, setBlocks] = useState<AddressBlock[]>([]);
  const [proxy, setProxy] = useState(false);
  const [described, setDescribed] = useState<Described>({});
  const [changed, setChanged] = useState(false);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const changing =
    <T,>(set: (next: T) => void) =>
    (next: T) => {
      setChanged(true);
      set(next);
    };

  const named = issuers.state === "ready" ? issuers.value.default !== undefined : undefined;
  useEffect(() => {
    if (named === false) setWay((now) => (now.way === "default" ? { way: "issuer" } : now));
  }, [named]);

  const target = targetOf(aim);
  const ready: true | string =
    hostname === "" ? "Type the name in DNS" : target === undefined ? "Choose a machine and a port" : mode !== "pass" && way.way !== "default" && asked(way) === undefined ? "Choose an issuer or a certificate" : true;

  return (
    <Sheet title="New host" unsaved={changed} close={close}>
      <Form
        submit="Create host"
        ready={ready}
        does={async () => {
          if (!target) return;
          const answer = await api.host.create({
            hostname,
            mode,
            to: target,
            certificate: mode === "pass" ? undefined : asked(way),
            from: blocksOf(blocks),
            proxyProtocol: proxy,
            ...described,
          });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Created ${hostname}` });
          go({ at: "hosts", open: answer.id });
        }}
        cancel={close}
        failure={failure}
      >
        <Section title="The name">
          <div className="flex flex-col gap-l">
            <TextField
              label="Name in DNS"
              holds={hostname}
              set={changing(setHostname)}
              example="app.example.com"
              hint="A name, or a wildcard one level deep: *.preview.example.com covers a.preview.example.com, but not preview.example.com or a.b.preview.example.com. If the name is in one of the cluster's zones, the cluster keeps its records; otherwise, you point it at the cluster yourself."
              mono
            />
            <SelectField<Mode>
              label="Mode"
              shape="cards"
              options={(["http", "tls", "pass"] as const).map((one) => ({ value: one, label: modes[one].label, says: modes[one].says }))}
              chosen={mode}
              choose={(next) => changing(setMode)(next ?? "http")}
            />
          </div>
        </Section>
        <Section title="Where it sends connections">
          <div className="flex flex-col gap-l">
            <MachinePortField holds={aim} set={changing(setAim)} nets={false} />
            <SwitchField
              label="Send the PROXY header"
              on={proxy}
              set={changing(setProxy)}
              says="Each connection to the machine starts with a PROXY protocol header, version 2, which carries the caller's address. Only turn this on if the program in the machine expects it; otherwise it cannot read the connections."
            />
          </div>
        </Section>
        {mode !== "pass" && (
          <Section title="Certificate" says="The certificate the cluster presents for this name when it ends TLS.">
            <CertificateChoice holds={way} set={changing(setWay)} hostname={hostname === "" ? undefined : hostname} offerDefault />
          </Section>
        )}
        <Section title="Who may connect">
          <BlocksField holds={blocks} set={changing(setBlocks)} />
        </Section>
        <Describing described={described} set={changing(setDescribed)} />
      </Form>
    </Sheet>
  );
}
