import { useEffect, useState } from "react";
import type { Host } from "@/api/types/names";
import { failed, type Failure } from "@/kit/failure";
import { Form } from "@/ui/form";
import { tell } from "@/ui/notice";
import { Section } from "@/ui/section";
import { Sheet } from "@/ui/sheet";
import { api } from "../console";
import { asked, CertificateChoice, useIssuers, type CertificateWay } from "./certificate-choice";

export function HostCertify({ host, done }: { host: Host; done: () => void }) {
  const issuers = useIssuers();
  const [way, setWay] = useState<CertificateWay>({ way: "issuer" });
  const [changed, setChanged] = useState(false);
  const [failure, setFailure] = useState<Failure | undefined>(undefined);
  const standard = issuers.state === "ready" ? issuers.value.default : undefined;
  useEffect(() => {
    if (!changed && standard !== undefined) setWay({ way: "issuer", issuer: standard });
  }, [standard, changed]);
  const certificate = asked(way);
  return (
    <Sheet title={`Change the certificate of ${host.hostname}`} unsaved={changed} close={done}>
      <Form
        submit="Change certificate"
        ready={certificate ? true : "Choose an issuer or a certificate"}
        does={async () => {
          if (!certificate) return;
          const answer = await api.host.certify({ host: host.id, certificate });
          if (failed(answer)) return setFailure(answer);
          tell({ tone: "done", says: `Changed the certificate of ${host.hostname}` });
          done();
        }}
        cancel={done}
        failure={failure}
      >
        <Section title="Certificate" says="The host uses the new certificate from then on, without closing any connections. A certificate issued for this host alone is removed once the host uses another one.">
          <CertificateChoice
            holds={way}
            set={(next) => {
              setChanged(true);
              setWay(next);
            }}
            hostname={host.hostname}
            offerDefault={false}
          />
        </Section>
      </Form>
    </Sheet>
  );
}
