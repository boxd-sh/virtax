import { useEffect, useState } from "react";
import type { IssuerName } from "@/api/types/certificates";
import { proves } from "@/api/types/certificates";
import type { Described, SecretRef } from "@/api/types/model";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { ListField } from "@/ui/list-field";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { SelectField } from "@/ui/select-field";
import { Sheet } from "@/ui/sheet";
import { Awaits } from "@/ui/gives-way";
import { Skeleton } from "@/ui/skeleton";
import { api } from "../console";
import { Describing } from "../describe";
import { close, go } from "../places";
import { SecretField } from "../secret-field";
import { useIssuers } from "./certificate-choice";

type Source = "issuer" | "secrets";

export function NewCertificate() {
  const listed = useIssuers();
  const [source, setSource] = useState<Source>("issuer");
  const [hostnames, setHostnames] = useState<string[]>([""]);
  const [issuer, setIssuer] = useState<IssuerName | undefined>(undefined);
  const [certificate, setCertificate] = useState<SecretRef | undefined>(undefined);
  const [key, setKey] = useState<SecretRef | undefined>(undefined);
  const [described, setDescribed] = useState<Described>({});
  const [changed, setChanged] = useState(false);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const touch =
    <T,>(set: (next: T) => void) =>
    (next: T) => {
      setChanged(true);
      set(next);
    };

  const standard = listed.state === "ready" ? listed.value.default : undefined;
  useEffect(() => {
    if (standard !== undefined) setIssuer((now) => now ?? standard);
  }, [standard]);

  const names = hostnames.map((name) => name.trim()).filter((name) => name !== "");
  const ready: true | string =
    source === "issuer" ? (names.length === 0 ? "Type at least one name" : issuer === undefined ? "Choose an issuer" : true) : certificate === undefined || key === undefined ? "Choose both secrets" : true;

  return (
    <Sheet title="New certificate" unsaved={changed} close={close}>
      <Form
        submit={source === "issuer" ? "Get certificate" : "Add certificate"}
        ready={ready}
        does={async () => {
          if (source === "issuer") {
            if (issuer === undefined) return;
            const answer = await api.certificate.issue({ hostnames: names, issuer, ...described });
            if (failed(answer)) return setFailure(answer);
            tell({ tone: "done", says: `Asked ${issuer} for the certificate` });
            go({ at: "certificates", open: answer.id });
          } else {
            if (certificate === undefined || key === undefined) return;
            const answer = await api.certificate.given({ certificate, key, ...described });
            if (failed(answer)) return setFailure(answer);
            tell({ tone: "done", says: "Added the certificate" });
            go({ at: "certificates", open: answer.id });
          }
        }}
        cancel={close}
        failure={failure}
      >
        <Section title="Where it comes from">
          <SelectField<Source>
            label="Source"
            shape="cards"
            options={[
              { value: "issuer", label: "Get one from an issuer", says: "The cluster obtains it for the names you give and renews it before it expires." },
              { value: "secrets", label: "Use one made elsewhere", says: "From two secrets you have already set: the certificate and its private key, in PEM format. The cluster reads the names from the certificate." },
            ]}
            chosen={source}
            choose={(next) => touch(setSource)(next ?? "issuer")}
          />
        </Section>
        {source === "issuer" ? (
          <Section title="Names and issuer">
            <div className="flex flex-col gap-l">
              <ListField
                label="Names in DNS"
                holds={hostnames}
                set={touch(setHostnames)}
                add="Add a name"
                example="app.example.com"
                hint="Each name, or a wildcard one level deep, such as *.preview.example.com."
                mono
              />
              <Awaits loading={listed} waiting={<Skeleton shape="button" />}>
                {(value) => (
                    <SelectField<IssuerName>
                      label="Issuer"
                      shape="menu"
                      options={value.issuers.map((one) => ({
                        value: one.name,
                        label: one.name === standard ? `${one.name} (default)` : one.name,
                        says:
                          one.kind === "ca"
                            ? "Signs immediately, for names that outside clients do not need to trust"
                            : {
                              http: "ACME, proved over HTTP: each name must already reach the cluster; no wildcards",
                              dns: "ACME, proved over DNS: each name must be in one of the cluster's zones, handed to it",
                              both: "ACME. Proved over DNS for names in the cluster's zones, over HTTP for any other name",
                            }[proves(one)],
                      }))}
                      chosen={issuer}
                      choose={touch(setIssuer)}
                      hint={value.issuers.length === 0 ? "The cluster's configuration does not name any issuers." : undefined}
                    />
                )}
              </Awaits>
            </div>
          </Section>
        ) : (
          <Section title="The two secrets" says="To renew the certificate, set both secrets again.">
            <div className="flex flex-col gap-l">
              <SecretField label="Certificate" holds={certificate} set={touch(setCertificate)} hint="The certificate, in PEM." />
              <SecretField label="Key" holds={key} set={touch(setKey)} hint="Its private key, in PEM." />
            </div>
          </Section>
        )}
        <Describing described={described} set={touch(setDescribed)} />
      </Form>
    </Sheet>
  );
}
